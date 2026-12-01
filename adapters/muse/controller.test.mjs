import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { frames, writeFrame } from '../worker-pipes.mjs';

test('Muse only forwards an MCP call for the accepted native original', { timeout: 15_000 }, async () => {
  const directory = await mkdtemp(join(tmpdir(), 'muse-controller-test-'));
  const nativeSession = randomUUID();
  const host = join(directory, 'fixture-host.mjs');
  const profile = join(directory, 'profile.json');
  let worker;
  try {
    await writeFile(profile, JSON.stringify({
      binary: host, home: directory, provider: 'meta', model: 'muse-wonder-1.0-contributor',
    }), { mode: 0o600 });
    await writeFile(host, `#!${process.execPath}
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
const frame = value => console.log(JSON.stringify({ jsonrpc: '2.0', ...value }));
const nativeSession = ${JSON.stringify(nativeSession)};
const tool = 'mcp__daimon_gateway__interaction_controller';
let configuration;
for await (const line of createInterface({ input: process.stdin })) {
  const { id, method, params } = JSON.parse(line);
  const reply = result => frame({ id, result });
  const event = (method, details) => frame({ method, params: { sessionId: nativeSession, ...details } });
  if (method === 'initialize') {
    assert.deepEqual(params.capabilities.requestedCapabilities, ['sessionMcp']);
    reply({ schema: { version: 1 }, experimentalApi: true, sessionDurability: 'durable' });
  } else if (method === 'account/read') {
    reply({ state: 'accountLogin', credentialRequired: true });
  } else if (method === 'session/start') {
    configuration = params.config.mcpServers.daimon_gateway;
    assert.deepEqual(Object.keys(configuration).sort(), ['args', 'command', 'transport']);
    reply({ session: { sessionId: nativeSession, workspaceRoot: process.cwd(), status: 'idle',
      approvalMode: { mode: 'allowAll' } } });
  } else if (method === 'turn/start') {
    const turnId = params.commandId;
    const mcp = spawn(configuration.command, configuration.args, { stdio: ['pipe', 'pipe', 'inherit'] });
    const output = createInterface({ input: mcp.stdout })[Symbol.asyncIterator]();
    const invoke = async (id, operation) => {
      mcp.stdin.write(JSON.stringify({
        jsonrpc: '2.0', id, method: 'tools/call',
        params: { name: 'interaction_controller', arguments: { operation, arguments: {} } },
      }) + '\\n');
      const response = JSON.parse((await output.next()).value);
      assert.equal(response.id, id);
      return response.result;
    };
    reply({ commandId: turnId, turnId, status: 'accepted', disposition: 'started', startedNewTurn: true });
    event('item/completed', { item: { kind: 'userMessage', turnId, commandId: turnId } });
    const observe = (callId, operation, itemTurn) => event('item/started', {
      item: { kind: 'toolCall', callId, tool, turnId: itemTurn, args: JSON.stringify({ operation, arguments: {} }) },
    });
    observe('foreign', 'session_request', 'foreign-turn');
    assert.equal((await invoke(1, 'session_request')).isError, true);
    observe('matched', 'capabilities', turnId);
    assert.equal((await invoke(2, 'capabilities')).content[0].text, 'matched');
    observe('matched', 'capabilities', turnId);
    assert.equal((await invoke(3, 'capabilities')).isError, true);
    mcp.stdin.end();
    event('item/completed', { item: { kind: 'agentMessage', turnId, messagePhase: 'finalAnswer', text: 'Finished' } });
    event('turn/completed', { turnId, terminal: 'completed' });
  }
}
`, { mode: 0o700 });
    worker = spawn(process.execPath, [
      fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url)), '--profile', profile, '--controller-v1',
    ], { stdio: ['pipe', 'pipe', 'inherit'] });
    const exit = once(worker, 'exit');
    const wire = frames(worker.stdout);
    const correlation = {
      schema: 'daimon-gateway.muse-turn/v1', inputId: randomUUID(), sessionId: randomUUID(),
    };
    const send = fields => writeFrame(worker.stdin, { ...correlation, ...fields });
    await send({ type: 'start', text: 'Exact original', body: {}, workspace: directory,
      resumeNativeSessionId: null, controller: true });
    assert.equal((await wire.next()).value.workAcceptance, true);
    await send({ type: 'submission_decision', committed: true, observeAcceptance: true, requireWork: true });
    assert.deepEqual((await wire.next()).value, {
      ...correlation, type: 'input_accepted', nativeSessionId: nativeSession,
    });
    assert.deepEqual((await wire.next()).value, {
      ...correlation, type: 'controller_call', nativeSessionId: nativeSession, callId: 1,
      operation: 'capabilities', arguments: {},
    });
    await send({ type: 'controller_reply', success: true, callId: 1, text: 'matched' });
    assert.equal((await wire.next()).value.outcome.text, 'Finished');
    assert.deepEqual(await exit, [0, null]);
  } finally {
    worker?.kill();
    await rm(directory, { recursive: true, force: true });
  }
});
