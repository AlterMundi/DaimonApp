import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { goalYield } from './goal-yield.mjs';
import { runClaudeTurn } from './turn.mjs';

const guard = () => {
  const hooks = goalYield({ PreToolUse: [{ matcher: 'Bash', hooks: ['kept'] }], PostToolUse: ['kept'] });
  assert.deepEqual(hooks.PreToolUse[0], { matcher: 'Bash', hooks: ['kept'] });
  assert.deepEqual(hooks.PostToolUse, ['kept']);
  return {
    tool: () => hooks.PreToolUse.at(-1).hooks[0]({ tool_name: 'Read' }),
    stop: async active => (await hooks.Stop[0].hooks[0]({ stop_hook_active: active })).continue === false,
  };
};

test('two refused replies in a row without tool work end the turn', async () => {
  const { stop, tool } = guard();
  assert.equal(await stop(false), false);
  assert.equal(await stop(true), true);
  // The first reply came with work: it is the answer, not a repetition.
  const worked = guard();
  assert.deepEqual(await worked.tool(), {});
  assert.deepEqual([await worked.stop(false), await worked.stop(true), await worked.stop(true)], [false, false, true]);
  // Work between replies starts the count again, however long the goal is.
  const long = guard();
  for (let round = 0; round < 40; round++) {
    await long.tool();
    assert.equal(await long.stop(round > 0), false);
    assert.equal(await long.stop(true), false);
  }
});

test('an end that nothing refused is never touched', async () => {
  const { stop } = guard();
  for (let turn = 0; turn < 5; turn++) assert.equal(await stop(false), false);
});

const sdkPath = process.env.CLAUDE_TEST_SDK_PATH;
const claudePath = process.env.CLAUDE_TEST_BINARY;
const cliVersion = process.env.CLAUDE_TEST_CLI_VERSION;
test('the installed Claude yields a waiting goal, delivers its first end and never cuts a working goal',
  { skip: !sdkPath || !claudePath, timeout: 110_000 }, async () => {
    const { query: native, tool, createSdkMcpServer } = await import(pathToFileURL(sdkPath));
    const root = await mkdtemp(join(tmpdir(), 'gateway-claude-goal-'));
    const body = { beingRef: 'b', embodimentId: 'e', incarnationId: 'i', manifestHash: 'm' };
    const status = { schema: 'dm.runtime.status/v1', integrity: 'ok', being_ref: 'b', manifest_hash: 'm',
      local_origin: { embodiment_id: 'e', incarnation_id: 'i' } };
    let script, replies, checks, calls;
    const server = createServer(async (request, response) => {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const asked = JSON.parse(Buffer.concat(chunks));
      let text;
      let command;
      if (!(asked.tools?.length > 3)) {
        checks++;
        text = JSON.stringify({ ok: await script.met?.(replies) === true, reason: 'Nobody has answered yet.' });
      } else {
        const next = JSON.stringify(asked.messages.at(-1)).includes('tool_result') ? undefined : script.work?.(replies + 1);
        if (next) { command = next; calls++; } else text = `Reply ${++replies}`;
      }
      const events = [
        ['message_start', { message: { id: 'msg_' + randomUUID(), type: 'message', role: 'assistant', model: asked.model,
          content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 1, output_tokens: 1 } } }],
        ['content_block_start', { index: 0, content_block: command
          ? { type: 'tool_use', id: 'toolu_' + randomUUID().replaceAll('-', ''), name: 'Bash', input: {} }
          : { type: 'text', text: '' } }],
        ['content_block_delta', { index: 0, delta: command
          ? { type: 'input_json_delta', partial_json: JSON.stringify(command) } : { type: 'text_delta', text } }],
        ['content_block_stop', { index: 0 }],
        ['message_delta', { delta: { stop_reason: command ? 'tool_use' : 'end_turn', stop_sequence: null },
          usage: { output_tokens: 1 } }],
        ['message_stop', {}],
      ];
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      response.end(events.map(([type, value]) => `event: ${type}\ndata: ${JSON.stringify({ type, ...value })}\n\n`).join(''));
    });
    try {
      await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
      const broker = { readStatus: async () => status, server: createSdkMcpServer({ name: 'fixture', tools: [
        tool('daimon_status', 'Synthetic status', {}, () => ({ content: [] }))] }) };
      const turn = async (sessionId, resume, text, turnScript = {}, query = native, steering, onProgress) => {
        script = turnScript;
        replies = checks = calls = 0;
        const checkpoints = [];
        const outcome = await runClaudeTurn({ query, broker, steering, expectedBody: body, toolNames: ['daimon_status'],
          beforeSubmit: () => true, signal: AbortSignal.timeout(40_000),
          onProgress: onProgress === null ? undefined : async item => { if (item.kind === 'checkpoint') checkpoints.push(item); },
          input: { id: randomUUID(), sessionId, text, resume, nativeGoalCommand: text.startsWith('/goal') },
          profile: { binary: claudePath, cwd: root, cliVersion, model: 'claude-sonnet-4-5', fullAccess: true,
            nativeCatalog: true, persistSession: true, env: { PATH: '/usr/bin:/bin', HOME: root, CLAUDE_CONFIG_DIR: root,
              CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', DISABLE_AUTOUPDATER: '1', DISABLE_TELEMETRY: '1',
              ENABLE_TOOL_SEARCH: 'false', ANTHROPIC_BASE_URL: 'http://127.0.0.1:' + server.address().port,
              ANTHROPIC_API_KEY: 'fixture-only' } } });
        assert.equal(outcome.phase, 'completed', JSON.stringify(outcome));
        assert.deepEqual(checkpoints, []);
        return outcome.text;
      };
      const session = randomUUID();
      assert.equal(await turn(session, false, '/goal a person has answered'), 'Reply 1');
      assert.equal(replies, 2);
      assert.match(await turn(session, true, '/goal'), /Goal active/);

      // The next message goes on with the goal: real work for longer than
      // Claude's own nine refusals, met at the end.
      const working = { work: next => next % 2 ? { command: 'true' } : undefined, met: done => done >= 24 };
      assert.equal(await turn(session, true, 'Go on.', working), 'Reply 24');
      assert.deepEqual([replies, calls, checks], [24, 12, 24]);
      assert.match(await turn(session, true, '/goal'), /No goal set/);

      // Without a goal a turn ends as always.
      assert.equal(await turn(session, true, 'Hello.'), 'Reply 1');
      assert.equal(replies, 1);

      // The first end comes after work, in a turn without a progress channel,
      // as when another conversation opened it.
      const later = randomUUID();
      const works = { work: next => next === 1 ? { command: 'true' } : undefined };
      assert.equal(await turn(later, false, '/goal a person has answered', works, native, undefined, null), 'Reply 1');
      assert.equal(await turn(later, true, 'What is the state?', {}, native, undefined, null), 'Reply 1');

      // A failing hook leaves Claude's own limit in charge.
      const broken = ({ prompt, options }) => native({ prompt, options: { ...options,
        hooks: { ...options.hooks, Stop: [{ hooks: [async () => { throw new Error('fixture'); }] }] } } });
      const other = randomUUID();
      assert.equal(await turn(other, false, '/goal a person has answered', {}, broken), 'Reply 1');
      assert.equal(replies, 9);

      // A message that arrives while the turn yields gets its own answer.
      const id = randomUUID();
      const results = [];
      let arrive;
      const arrived = new Promise(resolve => { arrive = resolve; });
      const steering = { ready: async () => {}, admit: async () => true, accepted: async () => {}, close() {},
        result: async (ids, text) => { results.push([ids, text]); },
        messages: (async function* () { await arrived; yield { id, text: 'And this?' }; })() };
      const late = { async met() { if (checks === 2) { arrive(); await new Promise(done => setTimeout(done, 500)); } } };
      const first = await turn(other, true, 'What is the state?', late, native, steering);
      assert.equal(first, 'Reply 1');
      assert.deepEqual(results, [[[id], 'Reply 3']]);
    } finally {
      server.closeAllConnections();
      await new Promise(resolve => server.close(resolve));
      await rm(root, { recursive: true, force: true });
    }
  });
