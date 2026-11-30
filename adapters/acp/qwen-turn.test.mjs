import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { access, mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { boundedMcpServers } from './bounded-worker.mjs';
import { runQwenTurn } from './qwen-turn.mjs';

const binary = process.env.QWEN_TEST_ACP_BINARY;
const answer = 'QWEN-ACP-PORTABILITY-OK';
const guidance = 'Apply the receiving body guidance. The next block is the current original.';
const settings = fileURLToPath(new URL('./qwen-pilot-settings.json', import.meta.url));

test('Qwen preserves native context across processes and honors the journal', {
  skip: !binary, timeout: 60_000,
}, async () => {
  const home = await mkdtemp(join(tmpdir(), 'qwen-acp-'));
  const cwd = join(home, 'workspace');
  const requests = [];
  const steerRoot = 'Use a tool before completing this ACP turn.';
  const deniedRoot = 'Try to read the ungranted file.';
  const correction = { id: randomUUID(), text: 'Change the planned answer after the tool.' };
  let correctionTaken = false;
  const interrupt = new AbortController();
  const server = createServer(async (request, response) => {
    const buffers = [];
    for await (const bytes of request) buffers.push(bytes);
    if (request.method === 'GET') {
      response.setHeader('content-type', 'application/json');
      response.end(JSON.stringify({ object: 'list', data: [{ id: 'fixture', object: 'model' }] }));
      return;
    }
    const payload = JSON.parse(Buffer.concat(buffers).toString());
    if (!payload.stream) {
      response.setHeader('content-type', 'application/json');
      response.end(JSON.stringify({
        id: 'fixture', created: 1, model: 'fixture', object: 'chat.completion',
        choices: [{ index: 0, message: { role: 'assistant', content: answer }, finish_reason: 'stop' }],
      }));
      return;
    }
    requests.push(payload);
    assert.equal(payload.model, 'fixture');
    if (JSON.stringify(payload.messages.at(-1)).includes('Interrupt this ACP turn')) {
      interrupt.abort();
      return;
    }
    const completion = {
      id: 'fixture', created: 1, model: 'fixture', object: 'chat.completion.chunk',
    };
    const needsTool = payload.messages.at(-1).role !== 'tool'
      && (JSON.stringify(payload.messages.at(-1)).includes(deniedRoot)
        || (JSON.stringify(payload.messages).includes(steerRoot) && !correctionTaken));
    const delta = needsTool ? { role: 'assistant', tool_calls: [{
      id: 'call_status_fixture', index: 0, type: 'function',
      function: { name: payload.tools.find(tool => tool.function?.name.endsWith('shared_skill')).function.name,
        arguments: '{"name":"fixture"}' },
    }, {
      id: 'call_read_fixture', index: 1, type: 'function',
      function: { name: 'read_file', arguments: JSON.stringify({ file_path: join(home, 'outside-workspace.txt') }) },
    }] } : { role: 'assistant', content: answer };
    const chunk = { ...completion, choices: [{ index: 0, delta, finish_reason: null }] };
    const end = { ...completion, choices: [{ index: 0, delta: {}, finish_reason: needsTool ? 'tool_calls' : 'stop' }] };
    response.setHeader('content-type', 'text/event-stream');
    response.end(`data: ${JSON.stringify(chunk)}\n\ndata: ${JSON.stringify(end)}\n\ndata: [DONE]\n\n`);
  });
  try {
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const baseUrl = `http://127.0.0.1:${server.address().port}/v1`;
    await mkdir(cwd);
    await writeFile(join(home, 'outside-workspace.txt'), 'Synthetic native file receipt.\n');
    await mkdir(join(home, 'fixture'));
    await writeFile(join(home, 'fixture', 'SKILL.md'), 'Synthetic skill tool receipt.\n');
    const env = {
      HOME: home, PATH: `${dirname(process.execPath)}:/usr/bin:/bin`,
      LANG: 'C.UTF-8', OPENAI_API_KEY: 'fixture-only', OPENAI_BASE_URL: baseUrl,
      OPENAI_MODEL: 'fixture',
      QWEN_CODE_SYSTEM_SETTINGS_PATH: settings, QWEN_CODE_SYSTEM_DEFAULTS_PATH: settings,
    };
    const mcpServers = boundedMcpServers({
      body: { beingRef: 'fixture', embodimentId: 'body', incarnationId: 'inc', manifestHash: 'hash' },
      matrixStatusCommand: [process.execPath, '-e', `console.log(${JSON.stringify(JSON.stringify({
        schema: 'dm.runtime.status/v1', integrity: 'ok', being_ref: 'fixture', manifest_hash: 'hash',
        local_origin: { embodiment_id: 'body', incarnation_id: 'inc' },
      }))})`, '--'],
      sharedSkillsDirectory: home,
    });
    async function step(text, expected, authorize = true) {
      let submissions = 0;
      const result = await runQwenTurn({
        binary, cwd, env, mcpServers, nativeSessionId: expected, freshSessionId: randomUUID(),
        model: 'fixture', text, instructions: guidance,
        beforeSubmit(id) {
          submissions++;
          if (expected) assert.equal(id, expected);
          return authorize;
        },
      });
      return { result, submissions };
    }
    const denied = await step('Original held by Gateway.', undefined, false);
    assert.equal(denied.result.phase, 'not_submitted');
    assert.equal(denied.submissions, 1);
    assert.equal(requests.length, 0);
    const first = await step('First ACP portability turn.');
    assert.equal(first.result.phase, 'completed', JSON.stringify(first.result));
    assert.equal(first.result.text, answer);
    await assert.rejects(access(join(home, '.qwen', 'settings.json')), { code: 'ENOENT' });
    const missing = await step('A missing binding must not reset the topic.',
      '00000000-0000-4000-8000-000000000000');
    assert.equal(missing.result.phase, 'not_submitted');
    assert.equal(missing.submissions, 0);
    const second = await step('Second ACP portability turn.', first.result.sessionId);
    assert.equal(second.result.phase, 'completed', JSON.stringify(second.result));
    assert.equal(second.result.sessionId, first.result.sessionId);
    assert.equal(requests.length, 2);
    for (const request of requests) {
      const names = (request.tools ?? []).map(tool => tool.function?.name);
      assert.ok(names.some(name => name?.endsWith('daimon_status')), JSON.stringify(names));
      assert.ok(names.some(name => name?.endsWith('shared_skill')), JSON.stringify(names));
    }
    assert.ok(JSON.stringify(requests[1].messages.at(-1).content).includes(guidance));
    assert.match(JSON.stringify(requests[1].messages), /First ACP portability turn/);
    assert.match(JSON.stringify(requests[1].messages), /Second ACP portability turn/);
    const steered = await runQwenTurn({
      binary, cwd, env, mcpServers, nativeSessionId: first.result.sessionId, model: 'fixture',
      text: steerRoot, unrestricted: true, beforeSubmit: () => true, signal: AbortSignal.timeout(12_000),
      takeCorrections(remaining) {
        if (!remaining || correctionTaken || requests.length < 3) return [];
        correctionTaken = true;
        return [correction];
      },
    });
    assert.deepEqual(steered, {
      phase: 'completed', sessionId: first.result.sessionId, text: answer,
      steerSubmitted: [correction.id], steerIncorporated: [correction.id],
    });
    assert.equal(requests.length, 4);
    assert.equal(requests[2].messages.some(message => JSON.stringify(message).includes(correction.id)), false);
    assert.equal(requests[3].messages.filter(message => JSON.stringify(message).includes(correction.id)).length, 1);
    assert.ok(requests[3].messages.some(message =>
      message.role === 'tool' && JSON.stringify(message.content).includes('Synthetic skill tool receipt.')));
    assert.ok(requests[3].messages.some(message => message.role === 'tool'
      && message.tool_call_id === 'call_read_fixture'));
    assert.ok(JSON.stringify(requests[3].messages).includes('Synthetic native file receipt.'));
    const refusedRead = await step(deniedRoot);
    assert.equal(refusedRead.result.phase, 'uncertain');
    assert.equal(refusedRead.result.reason, 'native_result_unconfirmed');
    assert.equal(requests.length, 5);
    const cancelled = await runQwenTurn({
      binary, cwd, env, mcpServers: [], nativeSessionId: first.result.sessionId, model: 'fixture',
      text: 'Interrupt this ACP turn.', interruptSignal: interrupt.signal, beforeSubmit: () => true,
    });
    assert.deepEqual(cancelled, {
      phase: 'interrupted', sessionId: first.result.sessionId,
    });
    assert.equal(requests.length, 6);
  } finally {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
    await rm(home, { recursive: true, force: true });
  }
});

test('Qwen refuses malformed and conflicting load responses before submission', async () => {
  const home = await mkdtemp(join(tmpdir(), 'qwen-acp-load-'));
  const stub = join(home, 'qwen');
  try {
    await writeFile(stub, `#!/usr/bin/env node
const { createInterface } = require('node:readline');
function send(message) {
  console.log(JSON.stringify({ jsonrpc: '2.0', ...message }));
}
createInterface({ input: process.stdin }).on('line', line => {
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    send({ id, result: {
      protocolVersion: 1, agentInfo: { name: 'qwen-code' },
      agentCapabilities: { loadSession: true },
    } });
  } else if (method === 'session/load') {
    const mode = process.env.LOAD_FIXTURE;
    if (mode === 'foreign-update') {
      send({ method: 'session/update', params: { sessionId: 'other', update: {
        sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Foreign history' },
      } } });
    }
    const result = mode === 'invalid' ? null : mode === 'foreign-id' ? { sessionId: 'other' } : {};
    send({ id, result });
  } else if (method === 'session/new' || method === 'session/prompt') {
    require('node:fs').writeFileSync('unexpected-foreground-operation', method);
    process.exit(2);
  }
});
`, { mode: 0o700 });
    for (const mode of ['invalid', 'foreign-id', 'foreign-update']) {
      let authorized = false;
      const result = await runQwenTurn({
        binary: stub, cwd: home, nativeSessionId: 'selected', mcpServers: [], text: 'Test original',
        env: { PATH: `${dirname(process.execPath)}:/usr/bin:/bin`, LOAD_FIXTURE: mode },
        beforeSubmit() { authorized = true; return true; },
      });
      assert.deepEqual(result, { phase: 'not_submitted', reason: 'qwen_session_unconfirmed' });
      assert.equal(authorized, false);
    }
    await assert.rejects(access(join(home, 'unexpected-foreground-operation')), { code: 'ENOENT' });
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});


test('Qwen checks the workspace provider and signed body before starting the CLI', {
  timeout: 5_000,
}, async () => {
  const home = await mkdtemp(join(tmpdir(), 'qwen-gateway-route-'));
  try {
    const cwd = join(home, 'workspace');
    const config = join(cwd, '.qwen');
    const binary = join(home, 'qwen');
    const marker = join(home, 'cli-started');
    const providerKeyFile = join(home, 'key');
    const profile = join(home, 'profile.json');
    const bodyGuidanceFile = join(home, 'guidance');
    const status = join(home, 'status.json');
    const observer = join(home, 'body-status.cjs');
    const body = { beingRef: 'fixture', embodimentId: 'body', incarnationId: 'inc', manifestHash: 'hash' };
    await mkdir(config, { recursive: true });
    await writeFile(binary, `#!/usr/bin/env node
require('node:fs').writeFileSync(${JSON.stringify(marker)}, 'started');
`, { mode: 0o700 });
    await writeFile(providerKeyFile, 'synthetic', { mode: 0o600 });
    await writeFile(bodyGuidanceFile, guidance, { mode: 0o600 });
    await writeFile(observer, "process.stdout.write(require('node:fs').readFileSync(process.argv[2]));");
    const observation = {
      schema: 'dm.runtime.status/v1', integrity: 'ok', being_ref: body.beingRef,
      manifest_hash: body.manifestHash,
      local_origin: { embodiment_id: body.embodimentId, incarnation_id: body.incarnationId },
    };
    await writeFile(status, JSON.stringify(observation));
    await writeFile(profile, JSON.stringify({ binary, cwd, stateRoot: home, model: 'fixture',
      body, providerKeyFile, bodyGuidanceFile,
      matrixStatusCommand: [process.execPath, observer, status] }), { mode: 0o600 });
    const worker = fileURLToPath(new URL('./qwen-gateway-worker.mjs', import.meta.url));
    async function run() {
      const child = spawn(process.execPath, [worker, '--profile', profile], {
        env: {}, stdio: ['pipe', 'ignore', 'ignore'],
      });
      const exit = once(child, 'close');
      child.stdin.end(JSON.stringify({ schema: 'daimon-gateway.qwen-turn/v1', type: 'start',
        inputId: randomUUID(), sessionId: randomUUID(), text: 'synthetic',
        body, workspace: cwd, resume: null }) + '\n');
      await exit;
    }
    const override = join(config, 'settings.json');
    await writeFile(override, JSON.stringify({ modelProviders: { openai: [{
      id: 'fixture', baseUrl: 'http://127.0.0.1:1/v1',
    }] } }));
    await run();
    await assert.rejects(access(marker), { code: 'ENOENT' });
    await rm(override);
    await writeFile(status, JSON.stringify({ ...observation, manifest_hash: 'different' }));
    await run();
    await assert.rejects(access(marker), { code: 'ENOENT' });
    await writeFile(status, JSON.stringify(observation));
    await run();
    await access(marker);
  } finally {
    await rm(home, { recursive: true, force: true });
  }
});

test('Qwen retains only its structured terminal subscription quota evidence', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'qwen-quota-'));
  const fixture = join(cwd, 'qwen-acp.mjs');
  try {
    await writeFile(fixture, `#!${process.execPath}
import { createInterface } from 'node:readline';
const emit = value => console.log(JSON.stringify({ jsonrpc: '2.0', ...value }));
const variant = process.env.FIXTURE_VARIANT;
for await (const line of createInterface({ input: process.stdin })) {
  const { id, method, params } = JSON.parse(line);
  if (method === 'initialize') {
    emit({ id, result: { protocolVersion: 1, agentInfo: {
      name: 'qwen-code', version: variant === 'different-version' ? '0.0.1' : '0.28.7',
    } } });
  } else if (method === 'session/new') {
    emit({ id, result: { sessionId: 'qwen-quota-native' } });
  } else if (method === 'session/prompt') {
    if (variant === 'worked') {
      emit({ method: 'session/update', params: { sessionId: params.sessionId, update: {
        sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'Observed work' },
      } } });
    }
    if (variant === 'completed') {
      emit({ method: 'session/update', params: { sessionId: params.sessionId, update: {
        sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: '402 quota exhausted' },
      } } });
      emit({ id, result: { stopReason: 'end_turn' } });
      continue;
    }
    emit({ id: variant === 'different-command' ? id + 1 : id, error: {
      code: -32603, message: 'Internal error', data: {
        details: '402 insufficient_quota, resets at 2030-01-01',
        ...(variant === 'untyped' ? {} : { subscriptionQuota: {
          type: 'subscription_quota', resetAt: variant === 'invalid-reset' ? 'unknown' : 1893456000,
        } }),
      },
    } });
  }
}
`, { mode: 0o700 });
    const run = variant => runQwenTurn({
      binary: fixture, cwd, env: { FIXTURE_VARIANT: variant }, mcpServers: [], text: 'Selected original',
      beforeSubmit: () => true, signal: AbortSignal.timeout(3000),
    });
    const limited = {
      phase: 'subscription_limited', sessionId: 'qwen-quota-native', terminalObserved: true,
      limit: { window: 'provider_tier', resets_at: 1893456000 },
    };
    assert.deepEqual(await run('typed'), limited);
    assert.deepEqual(await run('worked'), { ...limited, workObserved: true });
    assert.deepEqual(await run('invalid-reset'), { ...limited, limit: { window: 'provider_tier' } });
    for (const variant of ['untyped', 'different-version', 'different-command']) {
      assert.equal((await run(variant)).phase, 'uncertain', variant);
    }
    assert.equal((await run('completed')).phase, 'completed');
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});
