import assert from 'node:assert/strict';
import { Readable } from 'node:stream';
import { test } from 'node:test';

import { acpFrames } from './frames.mjs';

async function decode(message, options) {
  const wire = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
  const stream = Readable.from([wire.subarray(0, 500_000), wire.subarray(500_000)]);
  const messages = [];
  for await (const frame of acpFrames(stream, options)) messages.push(frame);
  return messages;
}

test('ACP allows a Qwen-sized command list only on an opted-in profile', async () => {
  const commands = {
    method: 'session/update',
    params: { sessionId: 'selected', update: {
      sessionUpdate: 'available_commands_update',
      availableCommands: [{ name: 'fixture', description: 'a'.repeat(650_346) }],
    } },
  };
  const options = { allowLargeCommandList: true };
  assert.deepEqual(await decode(commands, options), [{ jsonrpc: '2.0', ...commands }]);
  await assert.rejects(decode(commands), /exceeds bound/);
  await assert.rejects(decode({ id: 1, ...commands }, options), /exceeds bound/);
  await assert.rejects(decode({ id: 2, result: 'a'.repeat(650_346) }, options), /exceeds bound/);
  commands.params.update.availableCommands[0].description = 'a'.repeat(768 * 1024);
  await assert.rejects(decode(commands, options), /exceeds bound/);
});

async function decodeWire(wire, options) {
  const chunks = [];
  for (let i = 0; i < wire.length; i += 300_000) chunks.push(wire.subarray(i, i + 300_000));
  const messages = [];
  for await (const frame of acpFrames(Readable.from(chunks), options)) messages.push(frame);
  return messages;
}

function toolCall(bytes, extra = {}) {
  return { method: 'session/update', params: { sessionId: 'loaded', update: {
    sessionUpdate: 'tool_call', toolCallId: 'call_1', name: 'edit_file',
    args: { Replacement: '"\\}{'.repeat(Math.ceil(bytes / 5)) }, status: 'completed' } }, ...extra };
}

test('ACP passes an oversized tool call on without its content only when opted in', async () => {
  const options = { allowLargeCommandList: true, compactOversizedToolCalls: true };
  const next = { method: 'session/update', params: { sessionId: 'loaded', update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'ok' } } } };
  for (const size of [600_000, 2_000_000]) {
    const first = JSON.stringify({ jsonrpc: '2.0', ...toolCall(size) });
    const wire = Buffer.from(first + '\n' + JSON.stringify({ jsonrpc: '2.0', ...next }) + '\n');
    const messages = await decodeWire(wire, options);
    assert.deepEqual(messages, [{ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 'loaded',
      update: { sessionUpdate: 'tool_call', toolCallId: 'call_1', _meta: { gateway: { omittedBytes: Buffer.byteLength(first) } } } } },
    { jsonrpc: '2.0', ...next }]);
    await assert.rejects(decodeWire(wire, { allowLargeCommandList: true }), /exceeds bound/);
  }
});

test('ACP still refuses any other oversized frame', async () => {
  const options = { allowLargeCommandList: true, compactOversizedToolCalls: true };
  for (const size of [600_000, 2_000_000]) {
    const request = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...toolCall(size), id: 5 }) + '\n');
    await assert.rejects(decodeWire(request, options), /exceeds bound/);
    const chunk = Buffer.from(JSON.stringify({ jsonrpc: '2.0', method: 'session/update', params: { sessionId: 'loaded',
      update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'a'.repeat(size) } } } }) + '\n');
    await assert.rejects(decodeWire(chunk, options), /exceeds bound/);
    const reply = Buffer.from(JSON.stringify({ jsonrpc: '2.0', id: 2, result: 'a'.repeat(size) }) + '\n');
    await assert.rejects(decodeWire(reply, options), /exceeds bound/);
  }
  const truncated = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...toolCall(2_000_000) }).slice(0, -2) + '\n');
  await assert.rejects(decodeWire(truncated, options), /exceeds bound/);
  const unterminated = Buffer.from(JSON.stringify({ jsonrpc: '2.0', ...toolCall(2_000_000) }));
  await assert.rejects(decodeWire(unterminated, options), /Unterminated/);
});
