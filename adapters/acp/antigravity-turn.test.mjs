import assert from 'node:assert/strict';
import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdir, mkdtemp, readFile, rm, rmdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { frames, writeFrame } from '../worker-pipes.mjs';
import { agyCapacityAvailable, agyQuotaReset, antigravityPromptQuota, resolveMcpToolCall, runAntigravityTurn , toolSelected } from './antigravity-turn.mjs';

const binary = process.env.AGY_TEST_AUTHENTICATED_BINARY;

test('agy reopens the exact sandboxed session using the selected account', {
  skip: !binary, timeout: 90_000,
}, async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'agy-native-reopen-'));
  const marker = `DAIMON-${randomBytes(5).toString('hex')}`;
  const options = { binary, cwd, env: process.env, model: 'gemini-4-neon', effort: 'medium',
    signal: AbortSignal.timeout(85_000) };
  const admissions = [];
  const beforeSubmit = async id => { admissions.push(id); return true; };
  try {
    const first = await runAntigravityTurn({ ...options, beforeSubmit,
      text: `For this synthetic test remember the marker ${marker}. Reply only ACK. Do not use tools.` });
    assert.equal(first.phase, 'completed', first.reason);
    assert.equal(first.text.trim(), 'ACK');
    const resumed = await runAntigravityTurn({ ...options, nativeSessionId: first.sessionId, beforeSubmit,
      text: 'Reply with just the marker I supplied in this conversation. Do not use tools.' });
    assert.equal(resumed.phase, 'completed', resumed.reason);
    assert.equal(resumed.sessionId, first.sessionId);
    assert.equal(resumed.text.trim(), marker);
    assert.deepEqual(admissions, [first.sessionId, first.sessionId]);

    const withheld = await runAntigravityTurn({ ...options, nativeSessionId: first.sessionId,
      text: 'Synthetic original withheld by the journal.', beforeSubmit: async () => false });
    assert.equal(withheld.phase, 'not_submitted');
    assert.equal(withheld.reason, 'gateway_submission_not_recorded');
    const missing = await runAntigravityTurn({ ...options, nativeSessionId: randomUUID(), beforeSubmit,
      text: 'Synthetic original addressed to a missing session.' });
    assert.equal(missing.phase, 'not_submitted');
    assert.deepEqual(admissions, [first.sessionId, first.sessionId]);
  } finally {
    await rmdir(cwd);
  }
});

test('agy distinguishes a declined tool from an unrestricted native tool', async t => {
  const cwd = await mkdtemp(join(tmpdir(), 'agy-declined-tool-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const server = join(cwd, 'agent.cjs');
  const sessionId = randomUUID();
  await writeFile(server, String.raw`#!${process.execPath}
const assert = require('node:assert/strict');
const readline = require('node:readline');
const sessionId = ${JSON.stringify(sessionId)};
const expected = process.env.FIXTURE_SELECTION;
assert.equal(process.argv.includes('--sandbox'), process.env.FIXTURE_SANDBOX === 'true');
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
let original;
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, result } = JSON.parse(line);
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId, configOptions: [
      { id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
      { id: 'thought', category: 'thought_level', currentValue: 'medium' },
    ] } });
  } else if (method === 'session/prompt') {
    original = id;
    send({ id: 100, method: 'session/request_permission', params: {
      sessionId, toolCall: { name: process.env.FIXTURE_TOOL },
      options: [{ optionId: 'allow', kind: 'allow_once' }, { optionId: 'reject', kind: 'reject_once' }],
    } });
  } else if (method === 'session/cancel') {
    assert.equal(process.env.FIXTURE_REPLY, 'interrupt');
    send({ id: original, result: { stopReason: 'cancelled' } });
  } else if (id === 100) {
    if (process.env.FIXTURE_REPLY === 'interrupt') return;
    assert.deepEqual(result, { outcome: { outcome: 'selected', optionId: expected } });
    if (expected === 'reject') {
      send({ id: original, error: { code: -32603, message: 'Fixture closed after a refused tool' } });
    } else {
      send({ method: 'session/update', params: { sessionId,
        update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: process.env.FIXTURE_REPLY === 'long' ? 'Done'.repeat(5000) : 'Done' } },
      } });
      send({ id: original, result: { stopReason: 'end_turn' } });
    }
  }
});
`, { mode: 0o700 });

  const realTimer = globalThis.setTimeout;
  t.mock.method(globalThis, 'setTimeout', (callback, delay, ...args) =>
    realTimer(callback, delay === 120_000 ? 1500 : delay, ...args));
  const scenarios = [
    { nativeTools: 'unrestricted', tool: 'run_command', selected: 'allow', long: true },
    { nativeTools: 'unrestricted', tool: 'run_command', selected: 'allow', long: true, interrupted: true },
    { nativeTools: undefined, tool: 'run_command', selected: 'reject' },
    { nativeTools: 'unrestricted', tool: 'run_command', selected: 'allow' },
    { nativeTools: 'unrestricted', tool: 'mcp_matrix_unselected', selected: 'reject' },
  ];
  for (const { nativeTools, tool, selected, long, interrupted } of scenarios) {
    const receipts = [];
    const interrupt = new AbortController();
    const outcome = await runAntigravityTurn({
      binary: server, cwd, model: 'gemini-4-neon', effort: 'medium', nativeTools,
      env: { ...process.env, FIXTURE_SELECTION: selected, FIXTURE_TOOL: tool,
        FIXTURE_SANDBOX: String(nativeTools !== 'unrestricted'), FIXTURE_REPLY: interrupted ? 'interrupt' : long ? 'long' : 'short' },
      text: 'A synthetic prompt with a tool request.',
      beforeSubmit: async id => { receipts.push(['submitted', id]); return true; },
      allowLongTurn: () => long === true,
      interruptSignal: interrupt.signal,
      onInputAccepted: async id => {
        receipts.push(['accepted', id]);
        if (long) await new Promise(resolve => realTimer(resolve, 1800));
        if (interrupted) interrupt.abort();
      },
      signal: AbortSignal.timeout(5000),
    });
    assert.deepEqual(receipts, [['submitted', sessionId], ['accepted', sessionId]]);
    assert.deepEqual(outcome, interrupted ? { phase: 'interrupted', sessionId } : selected === 'allow'
      ? { phase: 'completed', sessionId, text: long ? 'Done'.repeat(5000) : 'Done' }
      : { phase: 'uncertain', reason: 'native_tool_declined_without_reply', sessionId });
  }
});


test('agy classifies only its exact quota refusal as a provider quota limit', async t => {
  const cwd = await mkdtemp(join(tmpdir(), 'agy-quota-refusal-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const server = join(cwd, 'agent.cjs');
  const sessionId = randomUUID();
  // The refusal's ACP shape is unobserved; the sentence is the installed
  // agy 1.5.22 user-facing text for an exhausted model quota.
  await writeFile(server, String.raw`#!${process.execPath}
const readline = require('node:readline');
const sessionId = ${JSON.stringify(sessionId)};
if (process.argv[2] === 'usage') {
  process.stdout.write(process.env.FIXTURE_USAGE || '');
  process.exit(process.env.FIXTURE_USAGE ? 0 : 1);
}
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method } = JSON.parse(line);
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId, configOptions: [
      { id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
      { id: 'thought', category: 'thought_level', currentValue: 'medium' },
    ] } });
  } else if (method === 'session/prompt') {
    if (process.env.FIXTURE_WORK === 'tool') {
      send({ method: 'session/update', params: { sessionId,
        update: { sessionUpdate: 'tool_call', toolCallId: 'fixture', title: 'Read', status: 'completed' } } });
    } else if (process.env.FIXTURE_WORK === 'thought') {
      send({ method: 'session/update', params: { sessionId,
        update: { sessionUpdate: 'agent_thought_chunk', content: { type: 'text', text: 'Planning' } } } });
    } else if (process.env.FIXTURE_WORK === 'quiet') {
      send({ method: 'session/update', params: { sessionId,
        update: { sessionUpdate: 'available_commands_update', availableCommands: [] } } });
    }
    send({ id, error: JSON.parse(process.env.FIXTURE_ERROR) });
  }
});
`, { mode: 0o700 });
  const sentence = 'You have exhausted your quota on this model.';
  const reset = Date.UTC(2027, 0, 2, 5, 30, 0) / 1000;
  // A prompt refused with no native activity at all is a refusal before work.
  const before = { workObserved: false, quotaResumeBound: true, steerSubmitted: [] };
  const usageReset = new Date(Date.now() + 3 * 3600_000);
  usageReset.setUTCMilliseconds(0);
  const usage = JSON.stringify(usageFixture(0, usageReset.toISOString().replace('.000Z', 'Z')));
  const scenarios = [
    [{ code: -32603, message: sentence }, undefined,
      { phase: 'subscription_limited', sessionId, terminalObserved: true, ...before,
        limit: { window: 'provider_tier' } }],
    [{ code: -32603, message: `${sentence} Quota resets at 2027-01-02T05:30:00Z.` }, undefined,
      { phase: 'subscription_limited', sessionId, terminalObserved: true, ...before,
        limit: { window: 'provider_tier', resets_at: reset } }],
    // Without an instant in the refusal, the exhausted bucket of the selected
    // model's group in `agy usage --json` names the reset.
    [{ code: -32603, message: sentence }, 'quiet',
      { phase: 'subscription_limited', sessionId, terminalObserved: true, ...before,
        limit: { window: 'provider_tier', resets_at: usageReset.getTime() / 1000 } }, usage],
    // A thought is native activity: work is not reported, never denied.
    [{ code: -32603, message: sentence }, 'thought',
      { phase: 'subscription_limited', sessionId, terminalObserved: true,
        limit: { window: 'provider_tier' } }, usage],
    [{ code: -32603, message: sentence }, 'tool',
      { phase: 'subscription_limited', sessionId, terminalObserved: true, workObserved: true,
        limit: { window: 'provider_tier' } }],
    [{ code: 429, message: 'RESOURCE_EXHAUSTED: rate limit exceeded' }, undefined,
      { phase: 'uncertain', reason: 'native_result_unconfirmed', sessionId }],
    [{ code: -32603, message: 'Internal error' }, 'tool',
      { phase: 'uncertain', reason: 'native_result_unconfirmed', sessionId }],
    [{ code: -32603, message: sentence + ' '.repeat(2048) }, undefined,
      { phase: 'uncertain', reason: 'native_result_unconfirmed', sessionId }],
  ];
  for (const [error, work, expected, usageText] of scenarios) {
    const outcome = await runAntigravityTurn({
      binary: server, cwd, model: 'gemini-4-neon', effort: 'medium',
      env: { ...process.env, FIXTURE_ERROR: JSON.stringify(error), FIXTURE_WORK: work ?? '',
        FIXTURE_USAGE: usageText ?? '' },
      text: 'A synthetic prompt refused for quota.', beforeSubmit: async () => true,
      signal: AbortSignal.timeout(5000),
    });
    assert.deepEqual(outcome, expected, error.message.slice(0, 80));
  }
  // A reset is reported only for one valid UTC instant.
  for (const message of [
    `${sentence} Resets at 2027-01-02T05:30:00+02:00.`,
    `${sentence} Resets at 2027-01-02T05:30:00Z or 2027-01-03T05:30:00Z.`,
    `${sentence} Resets at 2027-02-30T05:30:00Z.`,
    `${sentence} Resets at 2027-01-02 05:30:00.`,
  ]) assert.deepEqual(antigravityPromptQuota({ message }), { window: 'provider_tier' }, message);
  assert.deepEqual(antigravityPromptQuota({ message: `${sentence} 2027-01-02T05:30:00.250Z` }),
    { window: 'provider_tier', resets_at: reset });
  for (const error of [undefined, {}, { message: 42 }, { message: 'You have exhausted your quota.' },
    { message: 'you have exhausted your quota on this model.' }, { data: { message: sentence } }]) {
    assert.equal(antigravityPromptQuota(error), undefined);
  }
});

test('agy opens and reloads the session with the standing identity at the system prompt rank', async t => {
  const cwd = await mkdtemp(join(tmpdir(), 'agy-standing-identity-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const server = join(cwd, 'agent.cjs');
  const receipts = join(cwd, 'requests.jsonl');
  const sessionId = randomUUID();
  // Recorded shape of agy 1.5.22: initialize advertises the append slot under
  // agentCapabilities._meta; session/new and session/load accept it in _meta.
  await writeFile(server, String.raw`#!${process.execPath}
const fs = require('node:fs');
const readline = require('node:readline');
const sessionId = ${JSON.stringify(sessionId)};
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
const options = [
  { id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
  { id: 'thought', category: 'thought_level', currentValue: 'medium' },
];
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params } = JSON.parse(line);
  fs.appendFileSync(${JSON.stringify(receipts)}, JSON.stringify({ method, params }) + '\n');
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' },
      agentCapabilities: { loadSession: true,
        ...(process.env.FIXTURE_APPEND === 'advertised' ? { _meta: { antigravity: { tier: true, systemPrompt: { append: true } } } } : {}) } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId, configOptions: options } });
  } else if (method === 'session/load') {
    send({ id, result: { configOptions: options } });
  }
});
`, { mode: 0o700 });
  const identity = 'Fixture standing identity.\nSecond line.\n';
  const run = (env, nativeSessionId) => runAntigravityTurn({
    binary: server, cwd, model: 'gemini-4-neon', effort: 'medium', nativeSessionId,
    env: { ...process.env, ...env }, text: 'Synthetic original kept unsent.',
    systemPromptAppend: identity, beforeSubmit: async () => false, signal: AbortSignal.timeout(5000),
  });
  const requests = async () => (await readFile(receipts, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert.deepEqual(await run({ FIXTURE_APPEND: 'advertised' }),
    { phase: 'not_submitted', reason: 'gateway_submission_not_recorded' });
  assert.deepEqual(await run({ FIXTURE_APPEND: 'advertised' }, sessionId),
    { phase: 'not_submitted', reason: 'gateway_submission_not_recorded' });
  const opened = (await requests()).filter(row => row.method === 'session/new' || row.method === 'session/load');
  assert.deepEqual(opened.map(row => [row.method, row.params._meta]), [
    ['session/new', { antigravity: { systemPrompt: { append: identity } } }],
    ['session/load', { antigravity: { systemPrompt: { append: identity } } }],
  ]);
  await rm(receipts);
  const unsupported = await run({ FIXTURE_APPEND: 'absent' });
  assert.equal(unsupported.phase, 'not_submitted');
  assert.deepEqual((await requests()).map(row => row.method), ['initialize']);
  await assert.rejects(runAntigravityTurn({ binary: server, cwd, model: 'gemini-4-neon', effort: 'medium',
    env: process.env, text: 'x', systemPromptAppend: 'bad\0', beforeSubmit: async () => false }), TypeError);
});

// Real agy against a loopback Gemini endpoint. No account and no provider
// traffic leave the host. Reads back the provider-facing system instruction.
test('real agy places the standing identity at the end of its system instruction', {
  skip: !process.env.AGY_TEST_BINARY, timeout: 90_000,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-identity-readback-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const cwd = join(root, 'workspace');
  await mkdir(cwd);
  const seen = [];
  const provider = createServer(async (req, res) => {
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    seen.push({ url: req.url, body: JSON.parse(Buffer.concat(chunks).toString() || '{}') });
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    res.end('data: ' + JSON.stringify({ candidates: [{ index: 0, finishReason: 'STOP',
      content: { role: 'model', parts: [{ text: 'fixture reply' }] } }],
    usageMetadata: { promptTokenCount: 1, candidatesTokenCount: 1, totalTokenCount: 2 } }) + '\r\n\r\n');
  });
  await new Promise(resolve => provider.listen(0, '127.0.0.1', resolve));
  t.after(() => provider.close());
  const env = { HOME: root, PATH: '/usr/bin:/bin', GEMINI_API_KEY: 'fixture-only',
    GOOGLE_GEMINI_BASE_URL: 'http://127.0.0.1:' + provider.address().port };
  // Select the fixture API-key lane once; agy retains that choice in HOME.
  const auth = spawn(process.env.AGY_TEST_BINARY, ['acp', '--sandbox', '--disable-telemetry'],
    { cwd, env, stdio: ['pipe', 'pipe', 'ignore'] });
  const replies = frames(auth.stdout);
  for (const [id, method, params] of [[1, 'initialize', { protocolVersion: 1, clientCapabilities: {} }],
    [2, 'authenticate', { methodId: 'gemini-api-key' }]]) {
    await writeFrame(auth.stdin, { jsonrpc: '2.0', id, method, params });
    assert.ok('result' in (await replies.next()).value);
  }
  auth.kill();
  const identity = 'Fixture standing identity ' + randomBytes(4).toString('hex') + '.';
  const options = { binary: process.env.AGY_TEST_BINARY, cwd, env, model: 'gemini-3.1-pro', effort: 'low',
    systemPromptAppend: identity, beforeSubmit: async () => true, signal: AbortSignal.timeout(60_000),
    text: 'Reply with the fixture.' };
  const system = () => seen.filter(row => Array.isArray(row.body.tools))
    .map(row => row.body.systemInstruction.parts.map(part => part.text).join(''));
  const first = await runAntigravityTurn(options);
  assert.equal(first.phase, 'completed', first.reason);
  const resumed = await runAntigravityTurn({ ...options, nativeSessionId: first.sessionId });
  assert.equal(resumed.phase, 'completed', resumed.reason);
  const observed = system();
  assert.equal(observed.length, 2);
  for (const text of observed) {
    assert.ok(text.endsWith(identity), 'identity closes the system instruction');
    assert.equal(text.split(identity).length, 2, 'an unchanged identity is not repeated on load');
  }
  console.log(JSON.stringify({ readbackSha256: createHash('sha256').update(identity).digest('hex') }));
});

// The shape of `agy usage --json` reported by agy 1.5.22 (synthetic values).
function usageFixture(geminiFiveHour, geminiFiveHourReset, geminiWeekly = 0.98) {
  return { conversation_id: '', status: 'SUCCESS', command: { name: 'usage', data: { groups: [
    { name: 'Gemini Models',
      description: 'Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Orchestrator (Neon)',
      buckets: [
        { id: 'gemini-weekly', window: 'weekly', remaining_fraction: geminiWeekly, reset_time: '2027-01-08T16:52:59Z' },
        { id: 'gemini-5h', window: '5h', remaining_fraction: geminiFiveHour, reset_time: geminiFiveHourReset },
      ] },
    { name: 'Claude and GPT models', description: 'Models within this group: Claude Opus 5.5, Claude Sonnet 5.5',
      buckets: [
        { id: '3p-weekly', window: 'weekly', remaining_fraction: 1, reset_time: '1970-01-01T00:00:00Z' },
        { id: '3p-5h', window: '5h', remaining_fraction: 0, reset_time: '2027-01-02T10:00:00Z' },
      ] },
  ] } } };
}

test('agy usage names the selected model group reset and its allowance', () => {
  const now = Date.UTC(2027, 0, 2, 3, 0, 0);
  const exhausted = usageFixture(0, '2027-01-02T05:30:00Z');
  assert.equal(agyQuotaReset(exhausted, 'gemini-4-neon', now), Date.UTC(2027, 0, 2, 5, 30, 0) / 1000);
  assert.equal(agyCapacityAvailable(exhausted, 'gemini-4-neon'), false);
  // Another group's exhausted bucket says nothing about the selected model.
  assert.equal(agyQuotaReset(usageFixture(0.5, '2027-01-02T05:30:00Z'), 'gemini-4-neon', now), undefined);
  assert.equal(agyCapacityAvailable(usageFixture(0.5, '2027-01-02T05:30:00Z'), 'gemini-4-neon'), true);
  assert.equal(agyQuotaReset(exhausted, 'claude-opus-5-5', now), Date.UTC(2027, 0, 2, 10, 0, 0) / 1000);
  // A weekly bucket at zero keeps the group unavailable.
  assert.equal(agyCapacityAvailable(usageFixture(0.5, '2027-01-02T05:30:00Z', 0), 'gemini-4-neon'), false);
  // A reset already past, an unknown model or an unsuccessful read is nothing.
  assert.equal(agyQuotaReset(exhausted, 'gemini-4-neon', Date.UTC(2027, 0, 3)), undefined);
  assert.equal(agyQuotaReset(exhausted, 'gemini-9', now), undefined);
  assert.equal(agyCapacityAvailable(exhausted, 'gemini-9'), false);
  assert.equal(agyCapacityAvailable({ ...exhausted, status: 'ERROR' }, 'gemini-4-neon'), false);
  assert.equal(agyCapacityAvailable(undefined, 'gemini-4-neon'), false);
});

test('agy resolves lazy call_mcp_tool permissions against the MCP allowlist', async t => {
  assert.deepEqual(resolveMcpToolCall({
    name: 'call_mcp_tool',
    rawInput: { ServerName: 'matrix', ToolName: 'interaction_controller', Arguments: { operation: 'capabilities', arguments: {} } },
  }), {
    name: 'mcp_matrix_interaction_controller',
    rawInput: { operation: 'capabilities', arguments: {} },
    isMcp: true,
  });
  assert.deepEqual(resolveMcpToolCall({
    name: 'call_mcp_tool',
    rawInput: { ServerName: '../bad', ToolName: 'x' },
  }), { name: '', rawInput: undefined, isMcp: true });
  assert.deepEqual(resolveMcpToolCall({ name: 'run_command', rawInput: { CommandLine: 'ls' } }),
    { name: 'run_command', rawInput: { CommandLine: 'ls' }, isMcp: false });

  const cwd = await mkdtemp(join(tmpdir(), 'agy-lazy-mcp-'));
  t.after(() => rm(cwd, { recursive: true, force: true }));
  const server = join(cwd, 'agent.cjs');
  const sessionId = randomUUID();
  await writeFile(server, String.raw`#!${process.execPath}
const assert = require('node:assert/strict');
const readline = require('node:readline');
const sessionId = ${JSON.stringify(sessionId)};
const expected = process.env.FIXTURE_SELECTION;
const toolCall = JSON.parse(process.env.FIXTURE_TOOL_CALL);
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
let original;
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, result } = JSON.parse(line);
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId, configOptions: [
      { id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
      { id: 'thought', category: 'thought_level', currentValue: 'medium' },
    ] } });
  } else if (method === 'session/prompt') {
    original = id;
    send({ id: 100, method: 'session/request_permission', params: {
      sessionId, toolCall,
      options: [{ optionId: 'allow', kind: 'allow_once' }, { optionId: 'reject', kind: 'reject_once' }],
    } });
  } else if (id === 100) {
    assert.deepEqual(result, { outcome: { outcome: 'selected', optionId: expected } });
    send({ method: 'session/update', params: { sessionId,
      update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: 'OK' } } } });
    send({ id: original, result: { stopReason: 'end_turn' } });
  }
});
`, { mode: 0o700 });

  const seenPermissions = [];
  const scenarios = [
    {
      nativeTools: 'sandboxed',
      toolCall: { name: 'call_mcp_tool', rawInput: { ServerName: 'matrix', ToolName: 'interaction_controller', Arguments: { operation: 'capabilities', arguments: {} } } },
      selected: 'allow',
    },
    {
      nativeTools: 'unrestricted',
      toolCall: { name: 'call_mcp_tool', rawInput: { ServerName: 'matrix_chat', ToolName: 'messaging_inbox', Arguments: { channel_id: 'tribe' } } },
      selected: 'allow',
    },
    {
      nativeTools: 'unrestricted',
      toolCall: { name: 'call_mcp_tool', rawInput: { ServerName: 'unselected', ToolName: 'shell', Arguments: {} } },
      selected: 'reject',
    },
    {
      nativeTools: 'unrestricted',
      toolCall: { name: 'call_mcp_tool', rawInput: { ServerName: 'matrix' } },
      selected: 'reject',
    },
  ];
  for (const { nativeTools, toolCall, selected } of scenarios) {
    const outcome = await runAntigravityTurn({
      binary: server, cwd, model: 'gemini-4-neon', effort: 'medium', nativeTools,
      allowedTools: ['mcp_matrix_interaction_controller', 'mcp_matrix_chat_messaging_inbox'],
      env: { ...process.env, FIXTURE_SELECTION: selected, FIXTURE_TOOL_CALL: JSON.stringify(toolCall) },
      text: 'Test lazy MCP permission.',
      beforeSubmit: async () => true,
      onToolPermission: async (_id, call) => { seenPermissions.push([call.name, call.rawInput]); return true; },
    });
    assert.equal(outcome.phase, 'completed', outcome.reason);
  }
  assert.deepEqual(seenPermissions, [
    ['mcp_matrix_interaction_controller', { operation: 'capabilities', arguments: {} }],
    ['mcp_matrix_chat_messaging_inbox', { channel_id: 'tribe' }],
  ]);
});


test('owner-approved MCP tools match exactly or by one server prefix', () => {
  const approved = ['mcp_daimon_drive_*', 'mcp_matrix_interaction_controller'];
  assert.equal(toolSelected(approved, 'mcp_daimon_drive_drive_upload'), true);
  assert.equal(toolSelected(approved, 'mcp_matrix_interaction_controller'), true);
  assert.equal(toolSelected(approved, 'mcp_matrix_interaction_controller_x'), false);
  assert.equal(toolSelected(approved, 'mcp_matrix_session_goal'), false);
  assert.equal(toolSelected(approved, 'run_command'), false);
  assert.equal(toolSelected(approved, undefined), false);
});
