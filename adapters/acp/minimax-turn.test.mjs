import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { access, mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';

import { frames } from '../worker-pipes.mjs';
import { boundedMcpServers } from './bounded-worker.mjs';
import { observeMiniMaxCapacity, runMiniMaxTurn } from './minimax-turn.mjs';

const binary = process.env.MINIMAX_TEST_ACP_BINARY;

const matrixBinding = (home) => ({
  body: { beingRef: 'fixture', embodimentId: 'body', incarnationId: 'inc', manifestHash: 'hash' },
  matrixStatusCommand: [process.execPath, '-e', 'process.exit(1)'],
  sharedSkillsDirectory: home,
});

test('MiniMax observes quota through account RPC only', { timeout: 15_000 }, async () => {
  const home = await mkdtemp(join(tmpdir(), 'minimax-capacity-'));
  try {
    const fixture = join(home, 'quota-fixture');
    await writeFile(fixture, `#!${process.execPath}
const assert = require('node:assert/strict');
const readline = require('node:readline');
assert.deepEqual(process.argv.slice(2), ['acp']);
readline.createInterface({input: process.stdin}).on('line', line => {
  const request = JSON.parse(line);
  const {jsonrpc, id, method, params} = request;
  assert.equal(jsonrpc, '2.0');
  if (id === 1) {
    assert.equal(method, 'initialize');
    console.log(JSON.stringify({jsonrpc, id, result:{
      protocolVersion:1, agentInfo:{name:'minimax-code',version:'0.8.0'}
    }}));
  } else {
    assert.equal(id, 2);
    assert.equal(method, 'mcode/account/quota/read');
    assert.deepEqual(params, {});
    const response = JSON.parse(process.env.QUOTA_FIXTURE);
    console.log(JSON.stringify({jsonrpc,id,...response}));
  }
});
`, { mode: 0o700 });
    const reset = Date.now() + 180_000;
    const schema = 'mcode.token-plan-quota/v1';
    const fiveHour = { remainingPercent: 20, resetAtMs: reset, unlimited: false };
    const weekly = { remainingPercent: 30, unlimited: false };
    const observe = response => observeMiniMaxCapacity({
      binary: fixture, cwd: home, env: { QUOTA_FIXTURE: JSON.stringify(response) },
    });
    const positive = await observe({ result: { schema, fiveHour, weekly } });
    assert.ok(positive?.availableUntilMs > Date.now());
    assert.ok(positive.availableUntilMs < reset);
    assert.deepEqual(await observe({ result: {
      schema, fiveHour: { ...fiveHour, remainingPercent: 0 }, weekly,
    } }), { exhaustedUntilMs: reset });
    for (const result of [
      { schema },
      { schema, fiveHour: { ...fiveHour, resetAtMs: 1 }, weekly },
      { schema, fiveHour, weekly: { ...weekly, remainingPercent: 0 } },
      { schema, fiveHour, weekly: { ...weekly, remainingPercent: '100' } },
    ]) assert.equal(await observe({ result }), null);
    assert.equal(await observe({ error: { code: -32601, message: 'Method not found' } }), null);
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});

test('MiniMax Code loads its own exact session and waits for the Gateway journal', {
  skip: !binary, timeout: 60_000,
}, async () => {
  const home = await mkdtemp(join(tmpdir(), 'minimax-acp-'));
  const cwd = join(home, 'workspace');
  const guidanceFile = join(home, 'guidance.md');
  const guidance = 'The receiving body identity is MINIMAX-QUALIFICATION.';
  const requests = [];
  const heldText = 'Interrupt a MiniMax original while the provider is active.';
  const steerText = 'Accept a correction on this running MiniMax original.';
  const correction = { id: randomUUID(), text: 'Apply the MiniMax correction once.' };
  let queueCorrection;
  let markProviderEntered;
  const providerEntered = new Promise(resolve => { markProviderEntered = resolve; });
  const server = createServer(async (request, response) => {
    const buffers = [];
    for await (const bytes of request) buffers.push(bytes);
    if (request.method === 'GET') {
      response.setHeader('content-type', 'application/json');
      response.end(JSON.stringify({ object: 'list', data: [{ id: 'fixture', object: 'model' }] }));
      return;
    }
    const payload = JSON.parse(Buffer.concat(buffers).toString());
    requests.push(payload);
    if (JSON.stringify(payload.messages?.at(-1)?.content ?? null).includes(heldText)) {
      markProviderEntered();
      return;
    }
    if (JSON.stringify(payload.messages?.at(-1)?.content ?? null).includes(steerText)) {
      queueCorrection();
      // Keep the first model request active until MiniMax can consume the
      // correction. The provider sees the original and subsequent request.
      await delay(500);
    }
    const completion = { id: 'fixture', created: 1, model: 'fixture', object: 'chat.completion.chunk' };
    const chunk = { ...completion, choices: [{
      index: 0, delta: { role: 'assistant', content: 'MiniMax qualification.' }, finish_reason: null,
    }] };
    const end = { ...completion, choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] };
    if (payload.stream) {
      response.setHeader('content-type', 'text/event-stream');
      response.end(`data: ${JSON.stringify(chunk)}\n\ndata: ${JSON.stringify(end)}\n\ndata: [DONE]\n\n`);
    } else {
      response.setHeader('content-type', 'application/json');
      response.end(JSON.stringify({ ...completion, object: 'chat.completion', choices: [{
        index: 0, message: { role: 'assistant', content: 'MiniMax qualification.' }, finish_reason: 'stop',
      }] }));
    }
  });
  try {
    await mkdir(cwd);
    await writeFile(guidanceFile, guidance, { mode: 0o600 });
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const env = { HOME: home, PATH: `${dirname(process.execPath)}:/usr/bin:/bin`,
      LANG: 'C.UTF-8', MINIMAX_TEST_PROVIDER_KEY: 'fixture-only' };
    await promisify(execFile)(binary, [
      'provider', 'add', '--use', '--name', 'fixture',
      '--base-url', `http://127.0.0.1:${server.address().port}/v1`,
      '--api-format', 'openai-completions', '--model', 'fixture',
      '--api-key-env', 'MINIMAX_TEST_PROVIDER_KEY',
    ], { cwd, env, timeout: 20_000 });
    requests.length = 0;
    const run = options => runMiniMaxTurn({
      binary, cwd, env, guidanceFile, mcpServers: boundedMcpServers(matrixBinding(home)), beforeSubmit: () => true, ...options,
    });

    const denied = await run({ text: 'Held original.', beforeSubmit: () => false });
    assert.equal(denied.phase, 'not_submitted');
    assert.equal(requests.length, 0);
    const missing = await run({
      text: 'Missing session original.',
      nativeSessionId: '00000000-0000-4000-8000-000000000000',
      beforeSubmit: () => assert.fail('Cannot submit without matching history'),
    });
    assert.equal(missing.phase, 'not_submitted');
    assert.equal(requests.length, 0);

    const first = await run({ text: 'First MiniMax original.' });
    assert.equal(first.phase, 'completed', JSON.stringify(first));
    const second = await run({ text: 'Second MiniMax original.', nativeSessionId: first.sessionId });
    assert.equal(second.phase, 'completed', JSON.stringify(second));
    assert.equal(second.sessionId, first.sessionId);
    const names = requests.flatMap(payload => (payload.tools ?? []).map(tool => tool.function?.name));
    assert.ok(names.some(name => name?.endsWith('daimon_status')), JSON.stringify(names));
    assert.ok(names.some(name => name?.endsWith('shared_skill')), JSON.stringify(names));
    assert.ok(requests.some(payload => {
      const body = JSON.stringify(payload);
      return body.includes(guidance)
        && body.includes('First MiniMax original.') && body.includes('Second MiniMax original.');
    }));

    let notifyCorrection;
    const pending = [];
    queueCorrection = () => {
      pending.push(correction);
      notifyCorrection();
    };
    const steered = await run({
      text: steerText, nativeSessionId: first.sessionId, signal: AbortSignal.timeout(12_000),
      takeCorrections: size => pending.splice(0, size),
      listenForCorrections(listener) {
        notifyCorrection = listener;
        return () => { notifyCorrection = undefined; };
      },
    });
    assert.deepEqual(steered, {
      phase: 'completed', sessionId: first.sessionId, text: 'MiniMax qualification.\n\nMiniMax qualification.',
      steerSubmitted: [correction.id], steerIncorporated: [correction.id],
    });
    assert.equal(requests.filter(({ messages }) => messages?.some(message =>
      JSON.stringify(message.content).includes(correction.id))).length, 1);

    const cancel = new AbortController();
    const active = run({ text: heldText, nativeSessionId: first.sessionId, interruptSignal: cancel.signal });
    const arrived = await Promise.race([
      providerEntered.then(() => true), active.then(() => false),
    ]);
    cancel.abort();
    assert.equal(arrived, true);
    assert.deepEqual(await active, { phase: 'interrupted', sessionId: first.sessionId });
  } finally {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
    await rm(home, { recursive: true, force: true });
  }
});

test('MiniMax worker verifies the signed body and the OAuth selection before opening ACP', {
  timeout: 12_000,
}, async () => {
  const home = await mkdtemp(join(tmpdir(), 'minimax-gateway-'));
  try {
    const cwd = join(home, 'workspace');
    const status = join(home, 'matrix.cjs');
    const binary = join(home, 'mcode');
    const selectionFile = join(home, 'provider.json');
    const activePrompt = join(home, 'active-prompt');
    const hostToolDirectory = join(home, 'host-tools');
    const profile = join(home, 'profile.json');
    const bodyGuidanceFile = join(home, 'guidance.md');
    const body = { beingRef: 'fixture', embodimentId: 'body', incarnationId: 'inc', manifestHash: 'hash' };
    await mkdir(cwd);
    await mkdir(hostToolDirectory, { mode: 0o700 });
    await writeFile(join(hostToolDirectory, 'fixture-host-tool'),
      '#!/bin/sh\nprintf "%s" "owner tool available"\n', { mode: 0o700 });
    await writeFile(bodyGuidanceFile, 'Receiving guidance.', { mode: 0o600 });
    await writeFile(status, 'process.stdout.write(' + JSON.stringify(JSON.stringify({
      schema: 'dm.runtime.status/v1', integrity: 'ok',
      being_ref: body.beingRef, manifest_hash: body.manifestHash,
      local_origin: { embodiment_id: body.embodimentId, incarnation_id: body.incarnationId },
    })) + ');');
    await writeFile(binary, `#!/usr/bin/env node
const fs = require('node:fs');
if (process.argv[2] === 'provider') {
  if (require('node:child_process').execFileSync('fixture-host-tool', {encoding:'utf8'})
      !== 'owner tool available') process.exit(1);
  process.stdout.write(fs.readFileSync(${JSON.stringify(selectionFile)}));
} else {
  const lines = require('node:readline').createInterface({input: process.stdin});
  let active;
  let tool;
  lines.on('line', line => {
    const {id, method, params} = JSON.parse(line);
    let result;
    if (method === 'initialize') {
      result = {protocolVersion:1,agentCapabilities:{loadSession:true},
        agentInfo:{name:'minimax-code',version:'0.8.0'}};
    } else if (method === 'mcode/account/quota/read') {
      if (Object.keys(params).length || process.argv.length !== 3) process.exit(1);
      const window = {remainingPercent:50,unlimited:false};
      result = {schema:'mcode.token-plan-quota/v1',fiveHour:window,weekly:window};
    } else if (method === 'session/new') {
      tool = params.mcpServers[0];
      result = {sessionId:'minimax-selected'};
    } else if (method === 'session/prompt') {
      if (params.sessionId !== 'minimax-selected') throw new Error('Unexpected prompt session');
      active = id;
      fs.writeFileSync(${JSON.stringify(activePrompt)}, 'active');
      const mismatched = params.prompt[0].text === 'Mismatched fixture.';
      if (mismatched || params.prompt[0].text === 'Coordinate fixture.') {
        const { spawn } = require('node:child_process');
        const { createInterface } = require('node:readline');
        const peer = spawn(tool.command, tool.args, {
          env: Object.fromEntries(tool.env.map(({name,value}) => [name,value])),
          stdio:['pipe','pipe','ignore'],
        });
        const updates = createInterface({input: peer.stdout});
        const arguments_ = {operation:'capabilities', arguments:{}};
        const sessionId = 'minimax-selected';
        const toolCallId = 'native-tool-1';
        function update(fields) {
          console.log(JSON.stringify({jsonrpc:'2.0', method:'session/update',
            params:{sessionId, update:fields}}));
        }
        updates.once('line', line => {
          const outcome = JSON.parse(line).result;
          if (mismatched ? !outcome.isError
              : outcome.isError || outcome.content[0].text !== 'Scoped fixture result.') process.exitCode = 1;
          peer.stdin.end();
          update({sessionUpdate:'agent_message_chunk',content:{type:'text',text:'Coordinated fixture.'}});
          console.log(JSON.stringify({jsonrpc:'2.0', id:active, result:{stopReason:'end_turn'}}));
        });
        peer.stdin.write(JSON.stringify({jsonrpc:'2.0', id:1, method:'tools/call',
          params:{name:'interaction_controller',arguments:arguments_}})+'\\n');
        // ACP progress can race the MCP request on a separate pipe.
        setTimeout(() => {
          update({sessionUpdate:'tool_call',toolCallId,title:'mcp__matrix__interaction_controller'});
          const rawInput = mismatched ? {...arguments_, operation:'coordination_inputs'} : arguments_;
          update({sessionUpdate:'tool_call_update',toolCallId,status:'in_progress',rawInput});
        }, 90);
      }
      return;
    } else if (method === 'mcode/session/steer') {
      if (params.sessionId !== 'minimax-selected' || !params.text.includes(params.clientRequestId)) {
        throw new Error('Unexpected correction target');
      }
      console.log(JSON.stringify({jsonrpc:'2.0', id, error:{code:-32602,
        message:'Invalid params: Steering requires an admitted, active ACP prompt Turn for this Session.'}}));
      console.log(JSON.stringify({jsonrpc:'2.0', method:'session/update', params:{
        sessionId:params.sessionId, update:{sessionUpdate:'agent_message_chunk',
          content:{type:'text',text:'Root finished.'}},
      }}));
      console.log(JSON.stringify({jsonrpc:'2.0', id:active, result:{stopReason:'end_turn'}}));
      return;
    } else if (method === 'session/cancel') {
      if (params.sessionId !== 'minimax-selected' || active === undefined) {
        throw new Error('Unexpected cancellation target');
      }
      console.log(JSON.stringify({jsonrpc:'2.0', id:active, result:{stopReason:'cancelled'}}));
      return;
    } else {
      process.exitCode = 1;
      lines.close();
      return;
    }
    console.log(JSON.stringify({jsonrpc:'2.0', id, result}));
  });
}
`, { mode: 0o700 });
    const signed = { binary, cwd, stateRoot: home, bodyGuidanceFile, body, hostToolDirectory,
      matrixStatusCommand: [process.execPath, status] };
    const worker = fileURLToPath(new URL('./minimax-gateway-worker.mjs', import.meta.url));
    await writeFile(profile, JSON.stringify(signed), { mode: 0o600 });
    await writeFile(selectionFile, JSON.stringify({
      minimaxModelSource: 'token_plan', providers: [{ active: true, kind: 'minimax-oauth' }],
    }));
    const observation = await promisify(execFile)(process.execPath, [worker, '--observe-capacity', profile]);
    assert.ok(JSON.parse(observation.stdout).availableUntilMs > Date.now());
    await assert.rejects(access(activePrompt), { code: 'ENOENT' });
    async function prepare(config, kind, mode) {
      const interrupt = mode === 'interrupt';
      const refused = mode === 'late-correction';
      const control = mode === 'control' || mode === 'mismatch';
      await writeFile(profile, JSON.stringify(config), { mode: 0o600 });
      await writeFile(selectionFile, JSON.stringify({
        minimaxModelSource: 'token_plan', providers: [{ active: true, kind }],
      }));
      const child = spawn(process.execPath, [worker, '--profile', profile], {
        env: {}, stdio: ['pipe', 'pipe', 'ignore'],
      });
      const done = once(child, 'close');
      const pipe = frames(child.stdout);
      const start = { schema: 'daimon-gateway.minimax-turn/v1', type: 'start',
        inputId: randomUUID(), sessionId: randomUUID(), text: 'Kept original.',
        body: config.body, workspace: cwd, resume: null };
      if (control) Object.assign(start, {
        text:mode === 'mismatch' ? 'Mismatched fixture.' : 'Coordinate fixture.', controller:true,
      });
      child.stdin.write(JSON.stringify(start) + '\n');
      const preparation = await pipe.next();
      if (preparation.done) return (await done)[0];
      assert.equal(preparation.value.nativeSessionId, 'minimax-selected');
      assert.equal(preparation.value.workspace, cwd);
      assert.equal(preparation.value.targetedInterrupt, true);
      assert.equal(preparation.value.longTurn, true);
      assert.equal(preparation.value.steering, true);
      const { schema, inputId, sessionId } = start;
      const correlation = { schema, inputId, sessionId };
      child.stdin.write(JSON.stringify({ ...correlation, type: 'submission_decision',
        committed: interrupt || control || refused, ...(interrupt ? { targetedInterrupt: true } : {}),
        ...(refused ? { steering: true } : {}),
        ...(control ? { observeAcceptance:true,requireWork:true,longTurn:true } : {}) }) + '\n');
      if (interrupt) {
        // The peer supplies a native cancellation receipt only after the
        // prompt RPC reached the matching session.
        for (let remaining = 100; ; remaining--) {
          try {
            await access(activePrompt);
            break;
          } catch (error) {
            if (error.code !== 'ENOENT' || remaining === 0) throw error;
            await new Promise(resolve => setTimeout(resolve, 20));
          }
        }
        child.stdin.write(JSON.stringify({ ...correlation, type: 'interrupt' }) + '\n');
      }
      if (refused) {
        assert.deepEqual((await pipe.next()).value, { ...correlation, type: 'steer_ready' });
        child.stdin.write(JSON.stringify({ ...correlation, type: 'steer',
          id: randomUUID(), text: 'Use only if the native root is open.' }) + '\n');
      }
      if (control) {
        const accepted = (await pipe.next()).value;
        assert.deepEqual(accepted, { ...correlation, type:'input_accepted', nativeSessionId:'minimax-selected' });
        if (mode === 'control') {
          const call = (await pipe.next()).value;
          assert.deepEqual(call, { ...correlation, type:'controller_call', nativeSessionId:'minimax-selected',
            callId:1, operation:'capabilities', arguments:{} });
          child.stdin.write(JSON.stringify({ ...correlation, type:'controller_reply', callId:1,
            success:true, text:'Scoped fixture result.' })+'\n');
        }
      }
      const terminal = await pipe.next();
      if (interrupt) {
        assert.deepEqual(terminal.value.outcome, { phase: 'interrupted', sessionId: 'minimax-selected' });
      } else if (refused) {
        assert.deepEqual(terminal.value.outcome, {
          phase: 'completed', sessionId: 'minimax-selected', text: 'Root finished.', steerSubmitted: [],
        });
      } else if (control) {
        assert.deepEqual(terminal.value.outcome, { phase:'completed', sessionId:'minimax-selected',
          text:'Coordinated fixture.' });
      } else {
        assert.equal(terminal.value.outcome.phase, 'not_submitted');
      }
      child.stdin.end();
      return (await done)[0];
    }

    assert.equal(await prepare({ ...signed, body: { ...body, manifestHash: 'wrong' } }, 'minimax-oauth'), 1);
    assert.equal(await prepare(signed, 'minimax-api-key'), 1);
    assert.equal(await prepare(signed, 'minimax-oauth'), 0);
    assert.equal(await prepare(signed, 'minimax-oauth', 'interrupt'), 0);
    assert.equal(await prepare(signed, 'minimax-oauth', 'control'), 0);
    assert.equal(await prepare(signed, 'minimax-oauth', 'mismatch'), 0);
    assert.equal(await prepare(signed, 'minimax-oauth', 'late-correction'), 0);
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});
