// Drive the real Agent SDK and CLI against one isolated synthetic provider.
// No production account, conversation, workspace or tool server is used.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const [sdkPath, binary, mode] = process.argv.slice(2);
const nativeCatalog = mode === '--native-catalog';
assert(sdkPath && binary, 'Pass the selected SDK module and Claude Code executable');
const { query, createSdkMcpServer, tool } = await import(pathToFileURL(sdkPath));
const root = await mkdtemp(join(tmpdir(), 'claude-identity-tools-'));
const cwd = join(root, 'workspace');
await mkdir(cwd);
const outsideFile = join(root, 'outside.txt');
const childPrompt = 'CLD_FIXTURE_CHILD_84';
const childMarker = 'Synthetic child returned.';
let childCalls = 0;
let providerCalls = 0;
let childFinished;
const childProviderReturned = new Promise(resolve => { childFinished = resolve; });
let usage;
const session = randomUUID();
const steer = randomUUID();
const standing = 'Fixture daimon identity.';
const extra = 'Fixture correction received during the active turn.';
const plugin = join(cwd, 'fixture-plugin');
await mkdir(join(plugin, '.claude-plugin'), { recursive: true });
await mkdir(join(plugin, 'skills', 'probe'), { recursive: true });
await writeFile(join(plugin, '.claude-plugin', 'plugin.json'), '{"name":"fixture","version":"1.0.0"}');
await writeFile(join(plugin, 'skills', 'probe', 'SKILL.md'),
  '---\nname: probe\ndescription: Tool parity fixture\n---\nReturn this skill marker.');
const probeFile = join(cwd, 'probe.txt');
await writeFile(probeFile, 'Fixture original marker.\n');
const mcp = createSdkMcpServer({ name: 'fixture', version: '1',
  tools: [tool('read', 'Return a synthetic marker', {}, async () => ({
    content: [{ type: 'text', text: 'Fixture MCP marker.' }],
  }))] });
const toolNames = ['Bash', 'Edit', 'Write', 'Read', 'Glob', 'Grep', 'Skill', 'ToolSearch'];
const steps = [
  ['Bash', { command: 'printf "Fixture Bash marker."' }, 'Fixture Bash marker.'],
  ['Read', { file_path: probeFile }, 'Fixture original marker.'],
  ['Glob', { pattern: 'probe.txt', path: cwd }, 'probe.txt'],
  ['Grep', { pattern: 'Fixture original marker', path: cwd, output_mode: 'content' }, 'Fixture original marker'],
  ['Edit', { file_path: probeFile, old_string: 'Fixture original marker.', new_string: 'Fixture edited marker.' }],
  ['Write', { file_path: join(cwd, 'written.txt'), content: 'Fixture written marker.' }],
  ['Skill', { skill: 'fixture:probe' }],
  ['ToolSearch', { query: 'select:mcp__fixture__read' }],
  ['mcp__fixture__read', {}, 'Fixture MCP marker.'],
];
if (nativeCatalog) {
  for (const name of ['Glob', 'Grep']) steps.splice(steps.findIndex(step => step[0] === name), 1);
  steps.push(['Write', { file_path: outsideFile, content: 'Fixture outside marker.' }]);
  steps.push(['Agent', { description: 'Fixture child', prompt: childPrompt,
    subagent_type: 'general-purpose' }, 'Async agent launched successfully']);
}
let firstRequest;
const providerStarted = new Promise(resolve => { firstRequest = resolve; });
let verified = 0;
let failure;
let steerSeen = false;
let prefix;
const server = createServer(async (req, res) => {
  try {
    assert.equal(req.method, 'POST');
    assert(req.url.startsWith('/v1/messages'));
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks));
    providerCalls++;
    const isChild = nativeCatalog
      && JSON.stringify(body.messages.at(-1)?.content ?? '').includes(childPrompt)
      && !JSON.stringify(body.messages).includes('toolu_fixture_0');
    if (isChild) childCalls++;
    const prompt = body.system.map(block => block.text)
      .filter(text => !text.startsWith('x-anthropic-billing-header:'));
    const index = prompt.findIndex(text => text.startsWith(standing));
    if (!isChild) {
      assert(index >= 0 && prompt.join(' ').match(/Fixture daimon identity\./g).length === 1);
      prefix ??= prompt.slice(0, index).length;
    }
    const resultBlocks = body.messages.flatMap(message => Array.isArray(message.content) ? message.content : [])
      .filter(item => item.type === 'tool_result' && /^toolu_fixture_\d+$/.test(item.tool_use_id));
    for (const item of resultBlocks) {
      const n = Number(item.tool_use_id.slice('toolu_fixture_'.length));
      assert(!item.is_error, steps[n][0] + ' returned an error');
      if (steps[n]?.[2]) assert(JSON.stringify(item.content).includes(steps[n][2]), steps[n][0] + ' marker missing');
    }
    verified = Math.max(verified, resultBlocks.length);
    steerSeen ||= JSON.stringify(body.messages).includes(extra);
    const step = isChild ? undefined : steps[resultBlocks.length];
    if (resultBlocks.length === 0) firstRequest();
    const name = step?.[0];
    if (name) assert(body.tools.some(value => value.name === name), name + ' missing from provider catalog: ' + body.tools.map(tool => tool.name).join(', '));
    const block = step
      ? { type: 'tool_use', id: 'toolu_fixture_' + resultBlocks.length, name, input: {} }
      : { type: 'text', text: '' };
    const delta = step
      ? { type: 'input_json_delta', partial_json: JSON.stringify(step[1]) }
      : { type: 'text_delta', text: isChild ? childMarker : 'Fixture tools completed.' };
    const events = [
      ['message_start', { message: { id: 'msg_fixture_' + resultBlocks.length, type: 'message', role: 'assistant',
        model: body.model, content: [], stop_reason: null, stop_sequence: null,
        usage: { input_tokens: 1, output_tokens: 1 } } }],
      ['content_block_start', { index: 0, content_block: block }],
      ['content_block_delta', { index: 0, delta }],
      ['content_block_stop', { index: 0 }],
      ['message_delta', { delta: { stop_reason: step ? 'tool_use' : 'end_turn', stop_sequence: null },
        usage: { output_tokens: 1 } }],
      ['message_stop', {}],
    ];
    if (nativeCatalog && !isChild && !step) await childProviderReturned;
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    res.end(events.map(([type, data]) => `event: ${type}\ndata: ${JSON.stringify({ type, ...data })}\n\n`).join(''));
    if (isChild) childFinished();
  } catch (error) {
    failure ??= error;
    res.writeHead(400).end();
  }
});

try {
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  async function* input() {
    yield { type: 'user', uuid: randomUUID(), session_id: session, parent_tool_use_id: null,
      client_composed: true, message: { role: 'user', content: 'Run the synthetic tool fixture.' } };
    await providerStarted;
    yield { type: 'user', uuid: steer, session_id: session, parent_tool_use_id: null,
      origin: { kind: 'human' }, client_composed: true, priority: 'next',
      message: { role: 'user', content: extra } };
  }
  const abortController = new AbortController();
  const deadline = setTimeout(() => abortController.abort(), 30_000);
  const native = query({ prompt: input(), options: { abortController, cwd,
    pathToClaudeCodeExecutable: binary, sessionId: session, maxTurns: 16, persistSession: false,
    includePartialMessages: true, model: 'claude-sonnet-4-5', settingSources: [],
    strictMcpConfig: true,
    tools: nativeCatalog ? { type: 'preset', preset: 'claude_code' } : toolNames,
    allowedTools: nativeCatalog ? ['mcp__fixture__read'] : [...toolNames, 'mcp__fixture__read'],
    mcpServers: { fixture: { ...mcp, alwaysLoad: false } }, plugins: [{ type: 'local', path: plugin }],
    permissionMode: 'bypassPermissions', allowDangerouslySkipPermissions: true,
    systemPrompt: standing + '\n\nUse the tools in the selected workspace.',
    env: { PATH: '/usr/bin:/bin', HOME: cwd, CLAUDE_CONFIG_DIR: cwd, ENABLE_TOOL_SEARCH: 'true',
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', CLAUDE_CODE_GOAL_CHECKIN_MINUTES: '0',
      ANTHROPIC_BASE_URL: `http://127.0.0.1:${server.address().port}`, ANTHROPIC_API_KEY: 'fixture-only' },
  } });
  let acceptedSteer = false;
  try {
    for await (const event of native) {
      acceptedSteer ||= Array.isArray(event.user_message_uuids) && event.user_message_uuids.includes(steer);
      if (event.type === 'result') {
        if (failure) throw failure;
        assert.equal(event.subtype, 'success');
        if (event.parent_tool_use_id == null) usage = event.modelUsage;
      }
    }
  } finally {
    clearTimeout(deadline);
    native.close();
  }
  if (failure) throw failure;
  assert.equal(verified, steps.length);
  assert.equal(await readFile(probeFile, 'utf8'), 'Fixture edited marker.\n');
  assert.equal(await readFile(join(cwd, 'written.txt'), 'utf8'), 'Fixture written marker.');
  assert(steerSeen && acceptedSteer);
  if (nativeCatalog) {
    assert.equal(await readFile(outsideFile, 'utf8'), 'Fixture outside marker.');
    assert.equal(childCalls, 1);
    assert.equal(Object.values(usage ?? {}).reduce((sum, row) => sum + row.outputTokens, 0), providerCalls);
  }
  console.log(JSON.stringify({ version: execFileSync(binary, ['--version'], { encoding: 'utf8' }).split(' ')[0],
    tested: steps.map(step => step[0]), childCalls, providerCalls, usage, steerSeen, acceptedSteer, sdkPrefixBlocks: prefix }));
} finally {
  server.closeAllConnections();
  await new Promise(resolve => server.close(resolve));
  await rm(root, { recursive: true, force: true });
}
