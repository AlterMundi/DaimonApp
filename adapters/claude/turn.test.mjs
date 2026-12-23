import assert from 'node:assert/strict';
import { access, mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { randomUUID } from 'node:crypto';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { createHash } from 'node:crypto';
import { CLAUDE_AI_PUBLICATION_TOOLS, operatingAppendix, quotaStoppedAgents, runClaudeTurn, validContinuitySeed } from './turn.mjs';

const expectedBody = { beingRef: 'fixture-being', embodimentId: 'fixture-body', incarnationId: 'fixture-live', manifestHash: 'fixture-manifest' };
const status = {
  schema: 'dm.runtime.status/v1', integrity: 'ok', being_ref: expectedBody.beingRef,
  manifest_hash: expectedBody.manifestHash,
  local_origin: { embodiment_id: expectedBody.embodimentId, incarnation_id: expectedBody.incarnationId },
};
const connected = [{ name: 'matrix', source: 'sdk', status: 'connected', tools: [{ name: 'daimon_status' }] }];
const input = { id: 'f7a01e1c-e56e-4244-af02-dbf554097205',
  sessionId: '2aebcc8d-c0c8-494b-b751-91459dd88a94', text: 'Return the synthetic body status.' };

function options(overrides) {
  return {
    broker: { server: {}, readStatus: async () => status },
    expectedBody, toolNames: ['daimon_status'], input,
    profile: { binary: 'fixture', cwd: 'fixture', cliVersion: 'fixture-version', env: { CLAUDE_CONFIG_DIR: 'fixture' } },
    beforeSubmit() {},
    ...overrides,
  };
}

test('submission is recorded before input and loss leaves the same request uncertain', async () => {
  const success = {
    type: 'result', subtype: 'success', is_error: false,
    session_id: input.sessionId, result: 'Synthetic body status.',
  };
  const budgetExhausted = { ...success, subtype: 'error_max_budget_usd', is_error: true };
  for (const result of [
    success, undefined, { ...success, session_id: undefined }, { ...success, is_error: undefined },
    budgetExhausted, { ...budgetExhausted, session_id: undefined },
  ]) {
    const events = [];
    const resume = result === success;
    const outcome = await runClaudeTurn(options({
      input: { ...input, resume },
      beforeSubmit: (id, sessionId) => { events.push(['record', id, sessionId]); return true; },
      query: ({ prompt, options: nativeOptions }) => ({
        async initializationResult() {
          assert.equal(nativeOptions.resume, resume ? input.sessionId : undefined);
          assert.equal(nativeOptions.sessionId, resume ? undefined : input.sessionId);
          // Every work turn carries the blocking-wait guard.
          assert.equal(nativeOptions.hooks.PreToolUse[0].matcher, 'Bash');
          return { claude_code_version: 'fixture-version' };
        },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          for await (const request of prompt) {
            events.push(['input', request.message.content]);
          }
          yield { type: 'system', session_id: input.sessionId };
          if (result) yield result;
        },
        close() {},
      }),
    }));
    assert.deepEqual(events, [['record', input.id, input.sessionId], ['input', input.text]]);
    assert.equal(outcome.phase, result === success ? 'completed' : 'uncertain');
    assert.equal(outcome.sessionId, input.sessionId);
    if (result === budgetExhausted) assert.equal(outcome.reason, 'claude_budget_exhausted');
    else assert.notEqual(outcome.reason, 'claude_budget_exhausted');
  }
});

test('handoff acknowledgement resumes with read-only tools and no inherited MCP or plugins', async () => {
  for (const servers of [[], connected]) {
    let dispatched = false;
    const outcome = await runClaudeTurn(options({
      input: { ...input, text: '/goal clear', resume: true, handoffAcknowledgement: true },
      profile: {
        ...options().profile,
        fullAccess: true, nativeCatalog: true, hostTools: ['Bash', 'Write'],
        controller: {}, sharedSkills: { path: '/fixture', names: ['work'] },
      },
      beforeSubmit() { dispatched = true; return true; },
      query({ prompt, options: native }) {
        assert.equal(native.resume, input.sessionId);
        assert.deepEqual(native.tools, ['Read', 'Glob', 'Grep']);
        assert.deepEqual(native.allowedTools, [...native.tools, 'StructuredOutput']);
        assert.deepEqual(native.mcpServers, {});
        assert.equal(native.plugins, undefined);
        assert.equal(native.permissionMode, 'dontAsk');
        assert.equal(native.allowDangerouslySkipPermissions, undefined);
        assert.equal(native.settings.disableAllHooks, true);
        assert.equal(native.hooks, undefined);
        return {
          async initializationResult() {
            assert.equal((await native.canUseTool('Read', { file_path: 'README.md' })).behavior, 'allow');
            assert.equal((await native.canUseTool('StructuredOutput', { message: 'Ready.', question: null })).behavior, 'allow');
            assert.equal((await native.canUseTool('Write', { file_path: 'README.md' })).behavior, 'deny');
            assert.equal((await native.canUseTool('Bash', { command: 'touch marker' })).behavior, 'deny');
            return { claude_code_version: 'fixture-version' };
          },
          async mcpServerStatus() { return servers; },
          async *[Symbol.asyncIterator]() {
            for await (const message of prompt) {
              assert.equal(message.message.content, 'Attributed request for acknowledgement:\n/goal clear');
            }
            yield { type: 'result', subtype: 'success', is_error: false,
              session_id: input.sessionId, structured_output: { message: 'I understand.', question: null } };
          },
          close() {},
        };
      },
    }));
    assert.equal(dispatched, servers.length === 0);
    assert.equal(outcome.phase, servers.length === 0 ? 'completed' : 'not_submitted');
    if (!servers.length) assert.deepEqual(outcome.handoffAcknowledgement, { question: null });
  }
});

test('only qualified structured acknowledgement results can guide a later handoff', async () => {
  for (const [structured, expected] of [
    [{ message: 'I can proceed after this choice.', question: 'Which workspace?' }, 'Which workspace?'],
    [{ message: 'I can proceed.', question: null }, null],
    [{ message: 'I can proceed.' }, undefined],
    [{ message: 'I have a question.', question: '   ' }, undefined],
    [{ message: 'Question', question: 'é'.repeat(501) }, undefined],
    [{ message: 'I can proceed.', question: null, extra: 'override' }, undefined],
    [undefined, undefined],
  ]) {
    const outcome = await runClaudeTurn(options({
      input: { ...input, resume: true, handoffAcknowledgement: true },
      beforeSubmit: () => true,
      query({ prompt, options: native }) {
        assert.equal(native.outputFormat.type, 'json_schema');
        assert.deepEqual(native.outputFormat.schema.required, ['message', 'question']);
        return {
          async initializationResult() { return { claude_code_version: 'fixture-version' }; },
          async mcpServerStatus() { return []; },
          async *[Symbol.asyncIterator]() {
            for await (const _message of prompt) {}
            yield { type: 'result', subtype: 'success', is_error: false,
              session_id: input.sessionId, result: 'Unstructured fallback', structured_output: structured };
          },
          close() {},
        };
      },
    }));
    if (expected === undefined) {
      assert.equal(outcome.phase, 'uncertain');
      assert.equal(outcome.reason, 'claude_acknowledgement_unqualified');
      assert.equal(outcome.handoffAcknowledgement, undefined);
    } else {
      assert.equal(outcome.phase, 'completed');
      assert.equal(outcome.text, structured.message);
      assert.deepEqual(outcome.handoffAcknowledgement, { question: expected });
    }
  }
});

test('native input acceptance uses the exact root UUID before the final result', async () => {
  const status = { type: 'system', subtype: 'status', session_id: input.sessionId };
  let receipts = 0;
  const outcome = await runClaudeTurn(options({
    beforeSubmit: () => true,
    onInputAccepted() { receipts++; },
    query: ({ prompt }) => ({
      async initializationResult() { return { claude_code_version: 'fixture-version' }; },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        for await (const _request of prompt) {}
        yield { ...status, user_message_uuids: [input.sessionId] };
        yield { ...status, type: 'assistant', parent_tool_use_id: 'nested', user_message_uuids: [input.id] };
        assert.equal(receipts, 0);
        yield { ...status, user_message_uuids: [input.id] };
        assert.equal(receipts, 1);
        yield { ...status, type: 'assistant', user_message_uuids: [input.id] };
        assert.equal(receipts, 1);
        yield { type: 'result', subtype: 'success', is_error: false, session_id: input.sessionId, result: 'Done.' };
      },
      close() {},
    }),
  }));
  assert.equal(outcome.phase, 'completed');
  assert.equal(receipts, 1);
});

test('cumulative usage requires a complete native attribution and a valid model map', async () => {
  const resultId = '911842d8-c25a-4b7e-bd86-7d0d817e279b';
  const counts = { inputTokens: 12, outputTokens: 4, cacheReadInputTokens: 8, cacheCreationInputTokens: 2 };
  const modelUsage = { answer: counts, evaluator: counts };
  for (const [ids, usage, matching] of [
    [[input.id], modelUsage, true],
    [[input.sessionId], modelUsage, false],
    [[input.id, input.sessionId], modelUsage, false],
    [[input.id, input.id], modelUsage, false],
    [input.id, modelUsage, false],
    [[input.id], [counts], false],
  ]) {
    const outcome = await runClaudeTurn(options({
      beforeSubmit: () => true,
      query: ({ prompt }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          for await (const _request of prompt) {}
          yield { type: 'result', subtype: 'success', is_error: false,
            session_id: input.sessionId, result: 'Done.', uuid: resultId,
            user_message_uuids: ids, modelUsage: usage,
          };
        },
        close() {},
      }),
    }));
    assert.equal(outcome.phase, 'completed');
    assert.deepEqual(outcome.sessionUsage, matching
      ? { resultId, inputTokens: 24, outputTokens: 8, cacheReadInputTokens: 16, cacheCreationInputTokens: 4 }
      : undefined);
  }
});

test('only an explicitly selected human goal uses the native command mode', async () => {
  for (const [nativeGoalCommand, supported] of [[false, true], [true, true], [true, false]]) {
    const observed = [];
    const text = '/goal';
    const outcome = await runClaudeTurn(options({
      input: { ...input, text, nativeGoalCommand },
      beforeSubmit: () => { observed.push('committed'); return true; },
      query: ({ prompt }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async supportedCommands() { return supported ? [{ name: 'goal' }] : []; },
        async *[Symbol.asyncIterator]() {
          for await (const request of prompt) {
            observed.push('submitted');
            assert.equal(request.message.content, text);
            assert.equal(request.client_composed, nativeGoalCommand ? undefined : true);
            assert.deepEqual(request.origin, nativeGoalCommand ? { kind: 'human' } : undefined);
          }
          yield { type: 'result', subtype: 'success', is_error: false,
            session_id: input.sessionId, result: 'No goal set.' };
        },
        close() {},
      }),
    }));
    assert.deepEqual(observed, supported ? ['committed', 'submitted'] : []);
    assert.equal(outcome.phase, supported ? 'completed' : 'not_submitted');
    if (!supported) assert.equal(outcome.reason, 'claude_goal_command_unavailable');
  }
});

test('portable pause and resume cannot replace a Claude goal condition', async () => {
  for (const text of ['/goal pause', '/goal resume', '/goal  resume ', '/goal Pause', '/goal  RESUME ']) {
    const outcome = await runClaudeTurn(options({
      input: { ...input, text, nativeGoalCommand: true },
      beforeSubmit: () => assert.fail('A goal control must not commit native input'),
      query: () => assert.fail('A goal control must not start the native writer'),
    }));
    assert.deepEqual(outcome, { phase: 'not_submitted', reason: 'claude_goal_control_unavailable' });
  }
});

test('current artifact output stays visible beside the original when resuming Claude', async () => {
  const outputDirectory = '/workspace/.telecodex/topic-turns/71/9005-current/out';
  const fixture = options({});
  const outcome = await runClaudeTurn(options({
    input: { ...input, resume: true },
    profile: { ...fixture.profile, outputDirectory },
    beforeSubmit: () => true,
    query: ({ prompt }) => ({
      async initializationResult() { return { claude_code_version: 'fixture-version' }; },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        for await (const request of prompt) {
          assert.equal(request.uuid, input.id);
          const [policy, original] = request.message.content;
          assert.match(policy.text, /Never look for the latest output directory/);
          assert.ok(policy.text.includes(outputDirectory));
          assert.deepEqual(original, { type: 'text', text: input.text });
        }
        yield { type: 'result', subtype: 'success', is_error: false,
          session_id: input.sessionId, result: 'Done.' };
      },
      close() {},
    }),
  }));
  assert.equal(outcome.phase, 'completed');
});

test('fresh history quotes preserve the distinct current original at submission', async () => {
  const historySeed = { turn: 7, human: 'Review the layout.', assistant: 'I can update the layout next.' };
  const interruption = { turn: 8, human: 'Compare the two saved drafts.' };
  const text = 'Yes, do that.';
  const outcome = await runClaudeTurn(options({
    input: { ...input, text, historySeed, interruption },
    beforeSubmit: () => true,
    query: ({ prompt, options: nativeOptions }) => ({
      async initializationResult() {
        assert.match(nativeOptions.systemPrompt.append, /historical quotations only/);
        assert.ok(!nativeOptions.systemPrompt.append.includes(historySeed.assistant));
        return { claude_code_version: 'fixture-version' };
      },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        for await (const request of prompt) {
          assert.equal(request.uuid, input.id);
          const context = request.message.content[1];
          assert.match(context.text, /history only. Do not replay/);
          assert.deepEqual(JSON.parse(context.text.split('\n')[1]), interruption);
          assert.deepEqual(request.message.content, [
            { type: 'text', text: 'Gateway historical context (JSON):\n' + JSON.stringify(historySeed) },
            context,
            { type: 'text', text },
          ]);
        }
        yield { type: 'result', subtype: 'success', is_error: false,
          session_id: input.sessionId, result: 'I will update the layout.' };
      },
      close() {},
    }),
  }));
  assert.equal(outcome.phase, 'completed');
});

test('subscription refusal is retained without mistaking it for an unobserved result', async () => {
  const resetsAt = 1795719000;
  for (const [workKind, terminalObserved, nested, mixedStatus = false, foreignTerminal = false] of [
    [null, true, false], ['assistant', true, false], ['stream_event', true, false],
    [null, false, false], [null, true, true],
    [null, true, false, true], [null, true, false, false, true],
  ]) {
    const workObserved = workKind !== null;
    let receipts = 0;
    const outcome = await runClaudeTurn(options({
      beforeSubmit: () => true,
      onInputAccepted(work) {
        if (!work) return false;
        receipts++;
      },
      query: ({ prompt }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          for await (const request of prompt) {
            const session_id = request.session_id;
            yield { type: 'system', subtype: 'status', session_id,
              user_message_uuids: mixedStatus ? [request.uuid, 'other-input'] : [request.uuid] };
            if (workKind === 'assistant') yield { type: 'assistant', session_id, user_message_uuids: [request.uuid],
              message: { content: [{ type: 'tool_use' }] } };
            if (workKind === 'stream_event') yield { type: 'stream_event', session_id,
              event: { type: 'content_block_delta' } };
            yield { type: 'rate_limit_event', session_id,
              rate_limit_info: { status: 'rejected', rateLimitType: 'five_hour', resetsAt } };
            yield { type: 'assistant', session_id, parent_tool_use_id: null, error: 'rate_limit',
              message: { model: '<synthetic>', content: [{ type: 'text', text: 'Untrusted raw provider content' }] } };
            if (terminalObserved) yield { type: 'result', session_id, subtype: 'error_during_execution',
              is_error: true, ...(nested ? { parent_tool_use_id: 'nested' } : {}),
              ...(foreignTerminal ? { user_message_uuid: 'other-input' } : {}) };
          }
        },
        close() {},
      }),
    }));
    assert.equal(receipts, workKind === 'assistant' ? 1 : 0);
    assert.deepEqual(outcome, {
      phase: 'subscription_limited', sessionId: input.sessionId, workObserved, terminalObserved,
      quotaResumeBound: terminalObserved && !workObserved && !nested && !mixedStatus && !foreignTerminal,
      limit: { window: 'five_hour', resets_at: resetsAt },
    });
  }
});

test('a typed weekly limit without SDK reset data uses the observed future UTC hour', async (t) => {
  const message = "You've hit your weekly limit · resets 10pm (UTC)";
  t.mock.timers.enable({ apis: ['Date'], now: new Date('2026-11-28T21:04:19.769Z') });
  for (const [model, timestamp, expected] of [
    ['<synthetic>', '2026-11-28T21:04:19.769Z', { window: 'seven_day', resets_at: 1795903200 }],
    ['<synthetic>', '2026-11-28T22:01:00Z', { window: 'seven_day' }],
    ['claude-fable-fixture', '2026-11-28T21:04:19.769Z', {}],
  ]) {
    t.mock.timers.setTime(new Date(timestamp).getTime());
    const result = await runClaudeTurn(options({
      beforeSubmit: () => true,
      query: ({ prompt }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          const request = (await prompt.next()).value;
          const session_id = request.session_id;
          yield { type: 'assistant', session_id, parent_tool_use_id: null, error: 'rate_limit',
            message: { model, content: [{ type: 'text', text: message }] } };
          yield { type: 'result', session_id, subtype: 'error_during_execution', is_error: true };
        },
        close() {},
      }),
    }));
    assert.equal(result.phase, 'subscription_limited');
    assert.equal(result.text, undefined);
    assert.deepEqual(result.limit, expected);
  }
});

test('wrong receiving incarnation refuses before spawning Claude', async () => {
  const result = await runClaudeTurn(options({
    expectedBody: { ...expectedBody, incarnationId: 'replacement' },
    query: () => assert.fail('Unexpected query for mismatched identity'),
  }));
  assert.deepEqual(result, { phase: 'not_submitted', reason: 'matrix_identity_mismatch' });
});

test('unavailable Matrix refuses before spawning Claude', async () => {
  const result = await runClaudeTurn(options({
    broker: { readStatus: async () => { throw new Error('Fixture disconnected'); } },
    query: () => assert.fail('Unexpected query with Matrix unavailable'),
  }));
  assert.deepEqual(result, { phase: 'not_submitted', reason: 'matrix_identity_unverified' });
});

test('standing identity is first in the system append on fresh and resumed turns', async () => {
  const standingIdentity = 'Signed owner fixture.\n';
  for (const resume of [false, true]) {
    for (const fullAccess of [false, true]) {
      const bodyGuidance = 'Orientation.\n\n## Essence floor\n\nOld floor.\n\n## Work\nPreserve.\n';
      let systemPrompt;
      await runClaudeTurn(options({
        input: { ...input, resume },
        profile: { ...options().profile, standingIdentity, bodyGuidance, fullAccess },
        query({ options: nativeOptions }) {
          systemPrompt = nativeOptions.systemPrompt;
          throw new Error('Stop after inspecting the prompt');
        },
      }));
      assert.equal(systemPrompt?.preset, 'claude_code');
      const { append } = systemPrompt;
      assert.ok(append.startsWith(standingIdentity));
      assert.equal(append.split(standingIdentity).length, 2);
      assert.doesNotMatch(append, /Old floor/);
      assert.equal(append.includes('Orientation.'), fullAccess);
      assert.equal(append.includes('## Work\nPreserve.'), fullAccess);
    }
  }
});

test('the identity-first appendix follows the installed Claude Code version', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'claude-appendix-'));
  try {
    for (const version of ['2.1.9', '2.1.300', '2.2.0']) {
      await writeFile(join(directory, `claude-code-${version}.md`), version);
    }
    await writeFile(join(directory, 'claude-code-2.1.300.source.json'), '{}');
    const url = pathToFileURL(directory + '/');
    for (const [installed, expected] of [[[2, 1, 300], '2.1.300'], [[2, 1, 331], '2.1.300'],
      [[2, 1, 10], '2.1.9'], [[1, 0, 0], '2.2.0'], [null, '2.2.0']]) {
      assert.equal(operatingAppendix('unused', url, installed), expected);
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('identity-first mode preserves the native tool options and replaces the preset on resume', async () => {
  let preset;
  let custom;
  const capture = standingIdentityFirst => runClaudeTurn(options({
    input: { ...input, resume: true },
    profile: { ...options().profile, fullAccess: true, hostTools: ['Bash', 'Read', 'Edit'],
      standingIdentity: 'One exact identity.\n', standingIdentityFirst },
    query({ options: nativeOptions }) {
      if (standingIdentityFirst) custom = nativeOptions;
      else preset = nativeOptions;
      throw new Error('Stop after inspecting the configuration');
    },
  }));
  await capture(false);
  await capture(true);
  assert.ok(custom.systemPrompt.startsWith('One exact identity.\n'));
  assert.equal(custom.systemPrompt.split('One exact identity.').length, 2);
  assert.match(custom.systemPrompt, /Use Glob and Grep/);
  const appendix = operatingAppendix(options().profile.binary).trimEnd();
  assert.ok(custom.systemPrompt.startsWith('One exact identity.\n\n' + appendix + '\n\n'));
  assert.equal(preset.systemPrompt.preset, 'claude_code');
  assert.equal(custom.resume, input.sessionId);
  for (const field of ['tools', 'allowedTools', 'mcpServers', 'permissionMode', 'settings']) {
    assert.deepEqual(custom[field], preset[field], field);
  }
});

test('SDK turns never offer the claude.ai Artifact publication tools', async () => {
  assert.deepEqual([...CLAUDE_AI_PUBLICATION_TOOLS], ['Artifact', 'ArtifactData', 'ArtifactComments', 'ArtifactCheck']);
  for (const nativeCatalog of [false, true]) {
    let disallowed;
    await runClaudeTurn(options({
      profile: { ...options().profile, fullAccess: true, nativeCatalog },
      query({ options: nativeOptions }) {
        disallowed = nativeOptions.disallowedTools;
        throw new Error('Stop after inspecting the options');
      },
    })).catch(() => {});
    assert.deepEqual(disallowed, [...CLAUDE_AI_PUBLICATION_TOOLS], String(nativeCatalog));
  }
});

test('shared DMK guidance distinguishes recall from the selected native writer', async () => {
  const writer = '/fixture tools/dmk';
  for (const sharedDmkWriter of [undefined, writer]) {
    let append;
    const profile = { ...options().profile, sharedDmk: {}, sharedDmkWriter };
    await runClaudeTurn(options({
      profile,
      query({ options: nativeOptions }) {
        append = nativeOptions.systemPrompt.append;
        throw new Error('Stop after inspecting the prompt');
      },
    }));
    assert.match(append, /The DMK MCP connector provides contextual recall and reads/);
    assert.equal(append.includes(JSON.stringify(writer)), sharedDmkWriter === writer);
  }
});

test('committed private work can outlive startup while bounded work still expires', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  for (const profile of [
    { fullAccess: true },
    { fullAccess: true, maxBudgetUsd: 0.10 },
    { fullAccess: false },
  ]) {
    const bounded = !profile.fullAccess || profile.maxBudgetUsd !== undefined;
    const outcome = await runClaudeTurn(options({
      profile: { ...options().profile, ...profile },
      beforeSubmit: () => true,
      query: ({ prompt, options: nativeOptions }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          for await (const request of prompt) {
            t.mock.timers.tick(121_000);
            assert.equal(nativeOptions.abortController.signal.aborted, bounded);
            if (bounded) return;
            yield { type: 'result', subtype: 'success', is_error: false,
              session_id: request.session_id, result: 'Long private result.' };
          }
        },
        close() {},
      }),
    }));
    assert.equal(outcome.phase, bounded ? 'uncertain' : 'completed');
  }
});

const sdkPath = process.env.CLAUDE_TEST_SDK_PATH;
const cliVersion = process.env.CLAUDE_TEST_CLI_VERSION ?? '2.1.323';
const claudePath = process.env.CLAUDE_TEST_BINARY;
test('Claude progress keeps tool names, child status and only the active draft', async () => {
  const reported = [];
  const stream = (event, root = true) => ({
    type: 'stream_event', session_id: input.sessionId, parent_tool_use_id: null,
    ...(root ? { user_message_uuid: input.id } : {}), event,
  });
  const text = value => ({ type: 'content_block_delta', delta: { type: 'text_delta', text: value } });
  const child = (subtype, task_id, tool_use_id, fields = {}) => ({
    type: 'system', subtype, session_id: input.sessionId, task_id, tool_use_id, ...fields,
  });
  const assistant = (id, text, fields = {}) => ({
    type: 'assistant', session_id: input.sessionId, user_message_uuid: input.id,
    parent_tool_use_id: null, message: { id, content: [{ type: 'text', text }] }, ...fields,
  });
  const result = await runClaudeTurn(options({
    beforeSubmit: () => true,
    onProgress: async item => reported.push(item),
    query: ({ prompt, options: nativeOptions }) => ({
      async initializationResult() { return { claude_code_version: 'fixture-version' }; },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        assert.equal(nativeOptions.includePartialMessages, true);
        assert.equal((await prompt.next()).value.uuid, input.id);
        yield stream({ type: 'message_start' }, false);
        yield stream(text('Unattributed draft.'), false);
        yield stream({ type: 'message_start', message: { id: 'streamed' } });
        yield stream(text('Selected draft.'), false);
        yield stream({ type: 'content_block_start', content_block: {
          type: 'tool_use', id: 'agent-a', name: 'Agent', input: { private: 'omitted' },
        } });
        yield child('task_started', 'old-child', 'old-tool');
        yield child('task_started', 'child-a', 'agent-a', { description: 'omitted' });
        yield child('task_notification', 'child-a', 'agent-a', { status: 'completed', output_file: 'omitted' });
        yield stream({ type: 'message_stop' });
        yield stream(text('No active message.'), false);
        yield stream({ type: 'message_start' }, false);
        yield stream(text('Later message for the same original.'), false);
        yield stream({ type: 'message_stop' }, false);
        yield assistant('streamed', 'Selected draft duplicate.');
        yield assistant('full', 'Text from an attributed assistant message.');
        yield assistant('full', 'Duplicate assistant message.');
        yield assistant('unattributed', 'Unattributed assistant message.', { user_message_uuid: undefined });
        yield assistant('foreign', 'Foreign assistant message.', { user_message_uuid: 'different-original' });
        yield assistant('ambient', 'Ambient assistant message.', { ambient: true });
        yield assistant('child', 'Child assistant message.', { parent_tool_use_id: 'child-tool' });
        yield { ...stream({ type: 'message_start' }), user_message_uuid: 'different-original' };
        yield stream(text('Different original.'), false);
        yield stream({ type: 'message_stop' }, false);
        yield { type: 'result', session_id: input.sessionId, subtype: 'success',
          is_error: false, user_message_uuid: input.id, result: 'Selected final.' };
      },
      close() {},
    }),
  }));
  assert.deepEqual(reported, [
    { kind: 'draft', text: 'Selected draft.' },
    { kind: 'tool', name: 'Agent' },
    { kind: 'subagent', status: 'started' },
    { kind: 'subagent', status: 'completed' },
    { kind: 'draft', text: 'Later message for the same original.' },
    { kind: 'draft', text: 'Text from an attributed assistant message.' },
  ]);
  assert.equal(result.text, 'Selected final.');
});

test('Claude goal iterations publish their last root reply as checkpoints', async () => {
  const reported = [];
  const assistant = (id, text, fields = {}) => ({
    type: 'assistant', session_id: input.sessionId, parent_tool_use_id: null,
    message: { id, content: [{ type: 'text', text }] }, ...fields,
  });
  const goal = (iterations, extra = {}) => ({ type: 'active_goal', session_id: input.sessionId,
    uuid: crypto.randomUUID(), value: iterations === null ? null
      : { condition: 'done', iterations, set_at: 1, tokens_at_start: 0, ...extra } });
  const result = await runClaudeTurn(options({
    beforeSubmit: () => true,
    onProgress: async item => { if (item.kind === 'checkpoint') reported.push(item); },
    query: ({ prompt }) => ({
      async initializationResult() { return { claude_code_version: 'fixture-version' }; },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        assert.equal((await prompt.next()).value.uuid, input.id);
        yield goal(0);
        yield assistant('a', 'Working on step one.', { user_message_uuid: input.id });
        yield assistant('child', 'Child text.', { parent_tool_use_id: 'tool' });
        yield assistant('b', 'Step one done.');
        yield goal(1, { last_reason: 'not yet' });
        yield goal(1);
        yield assistant('c', 'Ambient.', { ambient: true });
        yield goal(2);
        yield assistant('d', 'Step two done.');
        yield goal(3);
        yield assistant('e', 'All done.');
        yield goal(null);
        yield { type: 'result', session_id: input.sessionId, subtype: 'success',
          is_error: false, user_message_uuid: input.id, result: 'All done.' };
      },
      close() {},
    }),
  }));
  assert.equal(result.phase, 'completed');
  assert.deepEqual(reported, [
    { kind: 'checkpoint', iteration: 1, text: 'Step one done.' },
    { kind: 'checkpoint', iteration: 3, text: 'Step two done.' },
  ]);
});

// The frames Claude Code sends when a native goal is not met, as recorded on
// 2.1.325 to 2.1.354. Each model request opens with a status frame stamped with
// the original; a refused end is a synthetic user message; no `active_goal`
// comes. After nine refusals without a tool call a keyed notification and an
// empty success close the turn.
const CAP = { type: 'system', subtype: 'notification', key: 'stop-hook-block-cap' };
const declared = id => `<daimon-result>{"requests":["${id}"],"covered":[]}</daimon-result>`;
const goalStream = (steps, end = {}) => ({ prompt }) => ({
  async initializationResult() { return { claude_code_version: 'fixture-version', capabilities: [] }; },
  async mcpServerStatus() { return connected; },
  async supportedCommands() { return [{ name: 'goal' }]; },
  async interrupt() { return { still_queued: [], cancelled: [] }; },
  async *[Symbol.asyncIterator]() {
    const { uuid } = (await prompt.next()).value;
    const base = { session_id: input.sessionId, parent_tool_use_id: null };
    const status = { ...base, type: 'system', subtype: 'status', user_message_uuids: [uuid] };
    yield { ...base, type: 'system', subtype: 'init',
      capabilities: ['interrupt_receipt_v1', 'interrupt_cancel_queued_v1'] };
    yield status;
    let id = 0;
    for (const step of steps) {
      if (step === 'lost') return;
      if (typeof step === 'function') { await step(); continue; }
      if (step === 'not met') {
        yield { ...base, type: 'user', isSynthetic: true, message: { role: 'user',
          content: [{ type: 'text', text: 'Stop hook feedback:\n[a person has answered]: Nobody has answered yet.' }] } };
        yield status;
      } else if (typeof step === 'string' || Array.isArray(step)) {
        const message = 'msg_' + id++;
        for (const text of [step].flat()) {
          yield { ...base, type: 'assistant', message: { id: message, content: [step === 'tool'
            ? { type: 'tool_use', id: 'toolu_' + id, name: 'Bash', input: {} } : { type: 'text', text }] } };
        }
      } else yield { ...base, ...step };
    }
    yield { ...base, type: 'result', subtype: 'success', is_error: false, terminal_reason: 'completed',
      stop_reason: 'end_turn', result: '', user_message_uuid: uuid, user_message_uuids: [uuid], ...end };
  },
  close() {},
});
const waits = count => Array.from({ length: count }, () => ['Waiting.', 'not met']).flat();
const goalTurn = async (steps, end, extra = {}) => {
  const checkpoints = [];
  const outcome = await runClaudeTurn(options({ beforeSubmit: () => true, query: goalStream(steps, end),
    onProgress: async item => { if (item.kind === 'checkpoint') checkpoints.push(item.text); }, ...extra }));
  return { outcome, checkpoints };
};
const completed = async (steps, text, end, extra) => {
  const { outcome, checkpoints } = await goalTurn(steps, end, extra);
  assert.deepEqual([outcome.phase, outcome.text, checkpoints], ['completed', text, []], JSON.stringify(outcome));
};

test('a goal that blocks the end nine times never costs the person the answer', () =>
  completed(['The real answer.', 'not met', ...waits(8), CAP], 'The real answer.\n\nWaiting.'));

test('corrections and answers after tool work are all delivered, in order', async () => {
  await completed(['It is 12', 'not met', 'Correction: it is 13', 'not met', ...waits(7), CAP],
    'It is 12\n\nCorrection: it is 13\n\nWaiting.');
  await completed(['First answer.', 'not met', 'tool', 'Second answer.', 'not met', 'Finished.'],
    'First answer.\n\nSecond answer.\n\nFinished.', { result: 'Finished.' });
  await completed(['Done.', 'not met', 'Done.'], 'Done.', { result: 'Done.' });
});

test('all the blocks of an answer are kept and its declaration stays internal', async () => {
  await completed([['Details: 13.', ' Thank you.'], 'not met', ...waits(8), CAP], 'Details: 13. Thank you.\n\nWaiting.');
  await completed([['Answer.', declared('a')], 'not met', ...waits(8), CAP], `Answer.\n\nWaiting.\n${declared('a')}`);
  await completed([`One.\n${declared('a')}`, 'not met', ['Two.', declared('b')]], `One.\n\nTwo.\n${declared('b')}`,
    { result: `Two.${declared('b')}` });
  const failed = { subtype: 'error_during_execution', is_error: true, result: undefined };
  for (const tag of [declared('a'), '<daimon-result>…</daimon-result>']) {
    assert.deepEqual((await goalTurn([['Answer.', tag], 'not met'], failed)).checkpoints, ['Answer.']);
    // A declaration alone is no answer.
    const { outcome, checkpoints } = await goalTurn([tag, 'not met', CAP]);
    assert.equal(outcome.reason, 'claude_result_unqualified');
    assert.deepEqual(checkpoints, []);
  }
});

test('an answer to another input is never delivered', async () => {
  const other = { type: 'assistant', user_message_uuid: 'different-original',
    message: { id: 'other', content: [{ type: 'text', text: 'Not yours.' }] } };
  for (const end of [{}, { subtype: 'error_during_execution', is_error: true }]) {
    const { outcome, checkpoints } = await goalTurn([other, ...Array(9).fill('not met'), CAP], end);
    assert.equal(outcome.reason, 'claude_result_unqualified');
    assert.deepEqual(checkpoints, []);
  }
  // A stamp of another input also voids the words before it that had not ended.
  await completed(['Yours.', 'not met', 'Half', other, 'not met', CAP], 'Yours.');
});

test('held answers never change how an interrupted, limited or failed turn ends', async () => {
  const answer = ['The real answer.', 'not met'];
  const stop = new AbortController();
  const stopped = await goalTurn([...answer, () => stop.abort()], {}, { interruptSignal: stop.signal });
  assert.equal(stopped.outcome.phase, 'interrupted');
  const limit = { type: 'assistant', error: 'rate_limit', message: { content: [] } };
  const event = { type: 'rate_limit_event', rate_limit_info: { status: 'rejected', rateLimitType: 'five_hour',
    resetsAt: Math.floor(Date.now() / 1000) + 3600 } };
  const limited = await goalTurn([...answer, event, limit, CAP]);
  assert.equal(limited.outcome.phase, 'subscription_limited', JSON.stringify(limited.outcome));
  const failed = await goalTurn([...answer, 'tool'], { subtype: 'error_during_execution', is_error: true, result: undefined });
  assert.equal(failed.outcome.reason, 'claude_result_unqualified');
  const lost = await goalTurn([...answer, 'lost']);
  assert.equal(lost.outcome.reason, 'claude_result_unobserved');
  // One refusal and an empty success is not a goal that used up its refusals.
  const vetoed = await goalTurn(answer);
  assert.equal(vetoed.outcome.reason, 'claude_result_unqualified');
  for (const turn of [stopped, limited, failed, lost, vetoed]) assert.deepEqual(turn.checkpoints, ['The real answer.']);
  const long = 'Á'.repeat(4000);
  const pieces = (await goalTurn([long, 'not met', 'lost'])).checkpoints;
  assert.equal(pieces.length, 3);
  assert.equal(pieces.join(''), long);
});

test('an iteration is a checkpoint or part of the reply, never both', async () => {
  const goal = iterations => ({ type: 'active_goal', value: { iterations } });
  for (const steps of [['The answer.', goal(1), 'not met'], ['The answer.', 'not met', goal(1)]]) {
    await completed([goal(0), ...steps, 'Finished.'], 'The answer.\n\nFinished.', { result: 'Finished.' });
  }
});

test('the reply of a long goal keeps its first and last texts and says what it left out', async () => {
  const steps = Array.from({ length: 40 }, (_, i) => [`${i} ` + 'x'.repeat(8000), 'not met']).flat();
  const { outcome } = await goalTurn([...steps, 'Finished.'], { result: 'Finished.' });
  assert.equal(outcome.phase, 'completed');
  assert(outcome.completeText.startsWith('0 x') && outcome.completeText.endsWith('\n\nFinished.'));
  assert.match(outcome.completeText, /Se omitieron 2\d respuestas intermedias/);
});

test('pinned Agent SDK observes the effective MCP catalog without releasing a prompt',
  { skip: !sdkPath || !claudePath, timeout: 25_000 }, async () => {
    const { query, tool, createSdkMcpServer } = await import(pathToFileURL(sdkPath));
    const root = await mkdtemp(join(tmpdir(), 'gateway-claude-preflight-'));
    try {
      for (const [name, extra, liveOnSecondRead, reason] of [
        ['exact', false, true, 'gateway_submission_not_recorded'],
        ['extra', true, true, 'claude_catalog_mismatch'],
        ['changed', false, false, 'matrix_identity_changed'],
        ['missing resume', false, true, 'claude_resume_session_missing'],
      ]) {
        const directory = join(root, name);
        await mkdir(directory, { mode: 0o700 });
        let readCount = 0;
        let committed = 0;
        let launched = 0;
        const fixtureTool = tool('daimon_status', 'Synthetic status', {}, () => {
          launched += 1;
          assert.fail('No prompt must reach the model');
        });
        const server = createSdkMcpServer({
          name: 'fixture-matrix',
          tools: extra ? [fixtureTool, tool('unexpected_tool', 'Unexpected', {}, () => assert.fail())] : [fixtureTool],
        });
        const outcome = await runClaudeTurn(options({
          query,
          input: { ...input, resume: name === 'missing resume' },
          broker: { server, readStatus: async () => {
            readCount += 1;
            return liveOnSecondRead || readCount === 1 ? status : null;
          }},
          profile: { binary: claudePath, cwd: directory, cliVersion, fullAccess: true, nativeCatalog: true, env: {
            HOME: directory, PATH: '/usr/bin:/bin', CLAUDE_CONFIG_DIR: directory,
            DISABLE_AUTOUPDATER: '1', DISABLE_TELEMETRY: '1',
          }},
          beforeSubmit() {
            committed += 1;
            return false; // Do not release a provider input during preflight.
          },
          signal: AbortSignal.timeout(7_000),
        }));
        assert.deepEqual(outcome, { phase: 'not_submitted', reason }, name);
        assert.equal(committed, name === 'exact' ? 1 : 0, name);
        assert.equal(launched, 0);
      }
    } finally {
      await rm(root, { recursive: true });
    }
  });

for (const adapter of ['SDK', 'Code Mode']) {
  test(`installed Claude ${adapter} reads during acknowledgement and restores work tools on the same native session`,
    { skip: !sdkPath || !claudePath, timeout: 40_000 }, async () => {
    const { query, tool, createSdkMcpServer } = await import(pathToFileURL(sdkPath));
    const root = await mkdtemp(join(tmpdir(), 'gateway-claude-acknowledgement-'));
    const readable = join(root, 'fixture.txt');
    const forbidden = join(root, 'must-not-write');
    const marker = 'Synthetic checkout contents.';
    await writeFile(readable, marker);
    const sessionId = randomUUID();
    const phaseTexts = ['Seed the checkout history.', 'Acknowledge this fixture.', 'Use the selected checkout.'];
    const phaseCounts = [0, 0, 0];
    let failure;
    let served = 0;
    const server = createServer(async (request, response) => {
      try {
        assert.equal(request.method, 'POST');
        assert.match(request.url, /^\/v1\/messages/);
        const chunks = [];
        for await (const chunk of request) chunks.push(chunk);
        const body = JSON.parse(Buffer.concat(chunks));
        const messages = JSON.stringify(body.messages);
        const phase = phaseTexts.findLastIndex(text => messages.includes(text));
        assert(phase >= 0);
        const tools = body.tools.map(value => value.name).sort();
        const step = phaseCounts[phase]++;
        let name;
        let values;
        let text;
        if (phase === 0) {
          assert(tools.includes('Bash') && tools.includes('Write') && tools.includes('mcp__matrix__daimon_status'), tools.join(', '));
          text = 'The checkout history is seeded.';
        } else if (phase === 1) {
          assert(messages.includes(phaseTexts[0]));
          assert.deepEqual(tools, ['Glob', 'Grep', 'Read', 'StructuredOutput']);
          if (step === 0) {
            name = 'Read';
            values = { file_path: readable };
          } else if (step === 1) {
            assert(messages.includes(marker));
            name = 'Bash';
            values = { command: 'touch ' + JSON.stringify(forbidden) };
          } else {
            const blocked = body.messages.flatMap(message => Array.isArray(message.content) ? message.content : [])
              .find(block => block.type === 'tool_result' && block.tool_use_id === 'toolu_ack_1');
            assert.equal(blocked?.is_error, true, 'An unadvertised shell call must fail');
            name = 'StructuredOutput';
            values = { message: 'I can review the checkout.', question: 'Which checkout?' };
          }
        } else {
          assert(messages.includes(phaseTexts[0]));
          assert(messages.includes(phaseTexts[1]));
          assert(tools.includes('Bash') && tools.includes('Write') && tools.includes('mcp__matrix__daimon_status'), tools.join(', '));
          assert(!tools.includes('StructuredOutput'));
          text = 'Synthetic work completed.';
        }
        const events = [
          ['message_start', { message: { id: 'msg_fixture_' + served++, type: 'message',
            role: 'assistant', model: body.model, content: [], stop_reason: null, stop_sequence: null,
            usage: { input_tokens: 1, output_tokens: 1 } } }],
          ['content_block_start', { index: 0, content_block: name
            ? { type: 'tool_use', id: 'toolu_ack_' + step, name, input: {} }
            : { type: 'text', text: '' } }],
          ['content_block_delta', { index: 0, delta: name
            ? { type: 'input_json_delta', partial_json: JSON.stringify(values) }
            : { type: 'text_delta', text } }],
          ['content_block_stop', { index: 0 }],
          ['message_delta', { delta: { stop_reason: name ? 'tool_use' : 'end_turn', stop_sequence: null },
            usage: { output_tokens: 1 } }],
          ['message_stop', {}],
        ];
        response.writeHead(200, { 'Content-Type': 'text/event-stream' });
        response.end(events.map(([type, value]) => 'event: ' + type + '\ndata: '
          + JSON.stringify({ type, ...value }) + '\n\n').join(''));
      } catch (error) {
        failure ??= error;
        response.writeHead(400).end();
      }
    });
    try {
      await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
      const broker = { readStatus: async () => status,
        server: createSdkMcpServer({ name: 'fixture', tools: [
          tool('daimon_status', 'Synthetic read-only status', {}, () => assert.fail('Unexpected fixture MCP call')),
        ] }) };
      const profile = { binary: claudePath, cwd: root, cliVersion, model: 'claude-sonnet-4-5',
        fullAccess: true, nativeCatalog: true, persistSession: true, env: {
          PATH: '/usr/bin:/bin', HOME: root, CLAUDE_CONFIG_DIR: root,
          CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', DISABLE_AUTOUPDATER: '1', DISABLE_TELEMETRY: '1',
          ENABLE_TOOL_SEARCH: 'false',
          ANTHROPIC_BASE_URL: 'http://127.0.0.1:' + server.address().port, ANTHROPIC_API_KEY: 'fixture-only',
        } };
      for (const [phase, text] of phaseTexts.entries()) {
        let outcome;
        if (phase === 1 && adapter === 'Code Mode') {
          const worker = fileURLToPath(new URL('./code-mode-worker.py', import.meta.url));
          const fixture = [
            'import importlib.util, json, sys',
            'spec = importlib.util.spec_from_file_location("worker", sys.argv[1])',
            'worker = importlib.util.module_from_spec(spec)',
            'spec.loader.exec_module(worker)',
            'print(json.dumps(worker.run_acknowledgement(*json.loads(sys.argv[2]))))',
          ].join('\n');
          const selected = { binary: claudePath, workspace: root, model: profile.model };
          const { stdout } = await promisify(execFile)('/usr/bin/python3',
            ['-B', '-c', fixture, worker, JSON.stringify([selected, profile.env, sessionId, true, text, []])],
            { timeout: 12_000 });
          outcome = JSON.parse(stdout);
        } else {
          outcome = await runClaudeTurn(options({ query, broker, profile,
            input: { id: randomUUID(), sessionId, text, resume: phase !== 0, handoffAcknowledgement: phase === 1 },
            beforeSubmit: () => true, signal: AbortSignal.timeout(10_000),
          }));
        }
        if (failure) throw failure;
        assert.equal(outcome.phase, 'completed', JSON.stringify(outcome));
        assert.equal(outcome.sessionId, sessionId);
        if (phase === 1) assert.deepEqual(outcome.handoffAcknowledgement, { question: 'Which checkout?' });
      }
      assert.deepEqual(phaseCounts, [1, 3, 1]);
      await assert.rejects(access(forbidden), { code: 'ENOENT' });
    } finally {
      server.closeAllConnections();
      await new Promise(resolve => server.close(resolve));
      await rm(root, { recursive: true });
    }
  });
}

test('Claude sends steer on the existing input stream and correlates the native result by UUID', async () => {
  const steer = { id: 'c230ad35-1c37-4b03-b60f-44d2f0fc58bf', text: 'Adjust the current work.' };
  for (const consumedInRoot of [true, false, null]) {
    const receipts = [];
    const early = [];
    let ready = false;
    const steering = {
      messages: (async function* () { yield steer; })(),
      admit: async () => ready,
      ready: async () => { ready = true; },
      accepted: async ids => early.push(...ids),
      close() {},
      result: async (ids, text) => { receipts.push([ids, text]); },
    };
    const result = {
      type: 'result', subtype: 'success', is_error: false, session_id: input.sessionId,
    };
    const outcome = await runClaudeTurn(options({
      beforeSubmit: () => true,
      steering,
      query: ({ prompt }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          assert.equal((await prompt.next()).value.uuid, input.id);
          yield { type: 'assistant', session_id: input.sessionId, user_message_uuid: input.id };
          const { value: next } = await prompt.next();
          assert.deepEqual(next, {
            type: 'user', uuid: steer.id, session_id: input.sessionId, parent_tool_use_id: null,
            origin: { kind: 'human' }, client_composed: true, priority: 'next',
            message: { role: 'user', content: steer.text },
          });
          if (consumedInRoot) {
            const partial = {type: 'stream_event', session_id: input.sessionId,
              event: {type: 'message_start'}, user_message_uuids: [input.id, steer.id]};
            yield partial;
            yield partial;
            assert.deepEqual(early, [steer.id]);
            assert.deepEqual(receipts, []);
          }
          yield { ...result, result: 'Unrelated reply.',
            user_message_uuid: '66df791f-a4aa-4c7c-82c7-6878f545beb8' };
          yield {
            ...result, result: 'Root reply.',
            user_message_uuids: consumedInRoot ? [input.id, steer.id] : [input.id],
          };
          if (consumedInRoot === false) yield {
            ...result, result: 'Separate reply.', user_message_uuid: steer.id,
          };
        },
        close() {},
      }),
    }));
    assert.deepEqual(outcome, {
      phase: 'completed', sessionId: input.sessionId, text: 'Root reply.', steerSubmitted: [steer.id],
    });
    assert.deepEqual(early, consumedInRoot ? [steer.id] : []);
    assert.deepEqual(receipts, consumedInRoot === null
      ? [] : [[[steer.id], consumedInRoot ? null : 'Separate reply.']]);
  }
});

test('a completed root keeps the exact native cancellation of its queued steer', async () => {
  const steer = { id: 'c230ad35-1c37-4b03-b60f-44d2f0fc58bf', text: 'Queued correction.' };
  const accepted = { still_queued: [], cancelled: [steer.id] };
  for (const [receipt, delay, text = 'Root completed.'] of [
    [accepted, 0],
    [accepted, 25],
    [accepted, 25, ''],
    [{ still_queued: [], cancelled: [input.id] }, 0],
    [{ still_queued: [steer.id], cancelled: [] }, 0],
    [undefined, Infinity],
  ]) {
    const interrupt = new AbortController();
    const outcome = await runClaudeTurn(options({
      beforeSubmit: () => true,
      interruptSignal: interrupt.signal,
      steering: {
        messages: (async function* () { yield steer; })(),
        admit: async () => true,
        ready: async () => {},
        close() {},
        result: () => assert.fail('The steer has no result'),
      },
      query: ({ prompt }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async interrupt(options) {
          assert.deepEqual(options, { cancelQueued: true });
          if (delay === Infinity) return new Promise(() => {});
          if (delay > 0) await new Promise(resolve => setTimeout(resolve, delay));
          return receipt;
        },
        async *[Symbol.asyncIterator]() {
          assert.equal((await prompt.next()).value.uuid, input.id);
          yield { type: 'system', subtype: 'init', session_id: input.sessionId,
            capabilities: ['interrupt_receipt_v1', 'interrupt_cancel_queued_v1'] };
          yield { type: 'assistant', session_id: input.sessionId, user_message_uuids: [input.id] };
          assert.equal((await prompt.next()).value.uuid, steer.id);
          interrupt.abort();
          await Promise.resolve();
          yield { type: 'result', subtype: 'success', is_error: false, session_id: input.sessionId,
            user_message_uuids: [input.id], result: text };
        },
        close() {},
      }),
    }));
    assert.equal(outcome.phase, text ? 'completed' : 'interrupted');
    assert.equal(outcome.text, text || undefined);
    assert.deepEqual(outcome.steerSubmitted, [steer.id]);
    assert.deepEqual(outcome.cancelled, receipt?.cancelled.includes(steer.id) ? [steer.id] : undefined);
  }
});

test('a quota-safe native resume frames history and submits only the new original', async () => {
  const outcome = await runClaudeTurn(options({
    input: { ...input, resume: true, quotaBoundary: true },
    beforeSubmit: () => true,
    query: ({ prompt, options: nativeOptions }) => ({
      async initializationResult() {
        assert.equal(nativeOptions.resume, input.sessionId);
        return { claude_code_version: 'fixture-version' };
      },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        const next = (await prompt.next()).value;
        assert.equal(next.uuid, input.id);
        const [context, original] = next.message.content;
        assert.match(context.text, /^Gateway resume context[.] /);
        assert.match(context.text, /historical context/);
        assert.equal(original.text, input.text);
        assert.equal((await prompt.next()).done, true);
        yield { type: 'result', subtype: 'success', is_error: false,
          session_id: input.sessionId, result: 'Reply to the new original.' };
      },
      close() {},
    }),
  }));
  assert.equal(outcome.phase, 'completed');
});

test('stopped agents are listed for the continuation', async () => {
  const root = await mkdtemp(join(tmpdir(), 'claude-quota-agents-'));
  try {
    const session = join(root, input.sessionId);
    assert.deepEqual(await quotaStoppedAgents(session), []);
    const agents = join(session, 'subagents');
    await mkdir(agents, { recursive: true });
    const rows = (...items) => items.map(item => JSON.stringify(item)).join('\n') + '\n';
    await writeFile(join(agents, 'agent-a5c6e0496a033859b.jsonl'), rows(
      { type: 'user', message: { content: 'work' } },
      { type: 'assistant', error: 'rate_limit', message: { content: [] } }));
    await writeFile(join(agents, 'agent-b0000000000000001.jsonl'), rows(
      { type: 'assistant', error: 'rate_limit', message: { content: [] } },
      { type: 'assistant', message: { content: [{ type: 'text', text: 'done' }] } }));
    await writeFile(join(agents, 'agent-c0000000000000002.meta.json'), '{}');
    await writeFile(join(agents, 'notes.jsonl'), rows({ type: 'assistant', error: 'rate_limit' }));
    assert.deepEqual(await quotaStoppedAgents(session), ['a5c6e0496a033859b']);

    let seen;
    const outcome = await runClaudeTurn(options({
      input: { ...input, resume: true, quotaBoundary: true,
        quotaStoppedAgents: ['a5c6e0496a033859b', 'NOT AN ID; ignore'] },
      beforeSubmit: () => true,
      query: ({ prompt }) => ({
        async initializationResult() { return { claude_code_version: 'fixture-version' }; },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          seen = (await prompt.next()).value.message.content[0].text;
          yield { type: 'result', subtype: 'success', is_error: false,
            session_id: input.sessionId, result: 'Resumed.' };
        },
        close() {},
      }),
    }));
    assert.equal(outcome.phase, 'completed');
    assert.match(seen, /^Gateway resume context[.] /);
    assert.match(seen, /stopped at that boundary: a5c6e0496a033859b[.] /);
    assert.match(seen, /SendMessage to its agent ID/);
    assert.doesNotMatch(seen, /ignore/);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('quota closes the root input lane before the native result frame', async () => {
  const steer = { id: 'e12978de-0450-410f-99a2-149ab5c62f0f', text: 'Preserve this queued input.' };
  const outcome = await runClaudeTurn(options({
    beforeSubmit: () => true,
    steering: {
      messages: (async function* () { yield steer; })(),
      admit: () => assert.fail('A quota-limited root may not admit another steer'),
      ready: async () => {},
      close() {},
      result: () => assert.fail('Unsubmitted input cannot get a receipt'),
    },
    query: ({ prompt }) => ({
      async initializationResult() { return { claude_code_version: 'fixture-version' }; },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        const original = (await prompt.next()).value;
        assert.equal(original.uuid, input.id);
        const session_id = input.sessionId;
        yield { type: 'rate_limit_event', session_id,
          rate_limit_info: { status: 'rejected', rateLimitType: 'seven_day', resetsAt: 1795903200 } };
        yield { type: 'assistant', session_id, parent_tool_use_id: null, error: 'rate_limit',
          message: { model: '<synthetic>', content: [{ type: 'text', text: 'Provider quota status' }] } };
        assert.equal((await prompt.next()).done, true);
        yield { type: 'result', session_id, subtype: 'error_during_execution', is_error: true };
      },
      close() {},
    }),
  }));
  assert.equal(outcome.phase, 'subscription_limited');
  assert.deepEqual(outcome.steerSubmitted, []);
  assert.equal(outcome.text, undefined);
});

test('a steer refused before being yielded is never claimed as submitted', async () => {
  const outcome = await runClaudeTurn(options({
    beforeSubmit: () => true,
    steering: {
      messages: (async function* () {
        yield { id: 'c230ad35-1c37-4b03-b60f-44d2f0fc58bf', text: 'Not admitted.' };
      })(),
      admit: async () => false,
      ready: async () => {},
      close() {},
      result: () => assert.fail('Unsubmitted input cannot get a receipt'),
    },
    query: ({ prompt }) => ({
      async initializationResult() { return { claude_code_version: 'fixture-version' }; },
      async mcpServerStatus() { return connected; },
      async *[Symbol.asyncIterator]() {
        assert.equal((await prompt.next()).value.uuid, input.id);
        yield { type: 'assistant', session_id: input.sessionId, user_message_uuid: input.id };
        assert.equal((await prompt.next()).done, true);
        yield { type: 'result', subtype: 'success', is_error: false,
          session_id: input.sessionId, user_message_uuid: input.id, result: 'Root reply.' };
      },
      close() {},
    }),
  }));
  assert.deepEqual(outcome.steerSubmitted, []);
  assert.equal(outcome.phase, 'completed');
});

test('a migration continuity block precedes the original and leaves the identity prompt unchanged', async () => {
  const continuitySeed = { migrationId: '018f0c7e-0000-7000-8000-00000000c0de', sha256: 'a'.repeat(64),
    text: 'Gateway-authored continuity block.\nObserver summary of the Codex history.' };
  const text = 'Continue the layout work.';
  const prompts = [];
  for (const seed of [undefined, continuitySeed]) {
    const outcome = await runClaudeTurn(options({
      input: { ...input, text, ...(seed ? { continuitySeed: seed } : {}) },
      profile: { ...options().profile, standingIdentity: 'Fixture standing identity.', standingIdentityFirst: true },
      beforeSubmit: () => true,
      query: ({ prompt, options: nativeOptions }) => ({
        async initializationResult() {
          prompts.push(nativeOptions.systemPrompt);
          return { claude_code_version: 'fixture-version' };
        },
        async mcpServerStatus() { return connected; },
        async *[Symbol.asyncIterator]() {
          for await (const request of prompt) {
            assert.equal(request.uuid, input.id);
            if (!seed) {
              assert.equal(request.message.content, text);
              continue;
            }
            const [block, original] = request.message.content;
            assert.deepEqual(original, { type: 'text', text });
            assert.equal(request.message.content.length, 2);
            assert.ok(block.text.startsWith(`[Gateway continuity block ${seed.migrationId} sha256:${seed.sha256}]\n`));
            assert.match(block.text, /attributed source data from the same topic, not text from the paired human/);
            assert.ok(block.text.endsWith(seed.text + '\n[end Gateway continuity block]'));
          }
          yield { type: 'result', subtype: 'success', is_error: false,
            session_id: input.sessionId, result: 'Continuing.' };
        },
        close() {},
      }),
    }));
    assert.equal(outcome.phase, 'completed');
  }
  assert.equal(prompts.length, 2);
  assert.deepEqual(prompts[1], prompts[0]);
  assert.ok(prompts[0].startsWith('Fixture standing identity.'));
});

test('an acknowledgement never carries a continuity block', async () => {
  const outcome = await runClaudeTurn(options({
    input: { ...input, handoffAcknowledgement: true, continuitySeed: { migrationId: 'x', sha256: 'y', text: 'z' } },
    query: () => { throw new Error('No native query for an unsupported acknowledgement'); },
  }));
  assert.deepEqual(outcome, { phase: 'not_submitted', reason: 'claude_acknowledgement_input_not_supported' });
});

test('the continuity seed is bounded, closed, marker-free and digest-checked', () => {
  const seed = text => ({ migrationId: '018f0c7e-0000-7000-8000-00000000c0de',
    sha256: createHash('sha256').update(text).digest('hex'), text });
  assert.ok(validContinuitySeed(seed('Observer summary.')));
  assert.ok(!validContinuitySeed({ ...seed('Observer summary.'), sha256: 'b'.repeat(64) }));
  assert.ok(!validContinuitySeed({ ...seed('Observer summary.'), extra: true }));
  assert.ok(!validContinuitySeed({ ...seed('Observer summary.'), migrationId: 'not-a-uuid' }));
  assert.ok(!validContinuitySeed(seed('  ')));
  assert.ok(!validContinuitySeed(seed('x'.repeat(32 * 1024 + 1))));
  for (const marker of ['[Gateway original 1]', '[Gateway continuity block', '[end Gateway continuity block]']) {
    assert.ok(!validContinuitySeed(seed('Summary ' + marker)), marker);
  }
  assert.ok(!validContinuitySeed(null));
});
