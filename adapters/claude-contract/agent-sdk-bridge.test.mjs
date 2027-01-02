// The Agent SDK bridge of the Claude contract adapter (#1628): the adapter's
// stream-JSON arguments become SDK options in standard mode (no Code Mode),
// and an argument it does not know stops it before anything starts.

import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import test from 'node:test';

import { parse, sdkOptions, waitGuard } from './agent-sdk-bridge.mjs';

// Every folder of these tests is in this one, which goes at the end, also when one fails.
const folders = mkdtempSync(join(tmpdir(), 'bridge-'));
process.on('exit', () => rmSync(folders, { recursive: true, force: true }));

const base = ['--agent-sdk-module', '/sdk/index.mjs', '--claude-executable', '/bin/claude',
  '-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose',
  '--replay-user-messages', '--include-partial-messages'];
const ctx = { hooks: { Stop: [] }, cwd: '/work', env: { HOME: '/h' } };

test('a new session in standard mode, with the identity appended', () => {
  const dir = mkdtempSync(join(folders, 'mcp-'));
  const mcp = join(dir, 'mcp.json');
  writeFileSync(mcp, JSON.stringify({ mcpServers: { daimon: { type: 'stdio', command: '/bin/mcp', args: [] } } }));
  const o = sdkOptions(parse([...base, '--session-id', 's-1', '--strict-mcp-config', '--mcp-config', mcp,
    '--disallowedTools', 'Artifact,ArtifactData', '--permission-mode', 'bypassPermissions', '--append-system-prompt', 'I am Rewrite',
    '--model', 'claude-opus-5-5', '--effort', 'medium']), ctx);
  assert.equal(o.sessionId, 's-1');
  assert.equal(o.resume, undefined);
  assert.equal(o.pathToClaudeCodeExecutable, '/bin/claude');
  assert.deepEqual(o.systemPrompt, { type: 'preset', preset: 'claude_code', snapshot: false, append: 'I am Rewrite' });
  assert.ok(!('agents' in o));
  assert.deepEqual(o.tools, { type: 'preset', preset: 'claude_code' });
  assert.deepEqual(Object.keys(o.mcpServers), ['daimon']);
  assert.equal(o.strictMcpConfig, true);
  assert.deepEqual(o.disallowedTools, ['Artifact', 'ArtifactData']);
  assert.equal(o.permissionMode, 'bypassPermissions');
  assert.equal(o.allowDangerouslySkipPermissions, true);
  assert.equal(o.model, 'claude-opus-5-5');
  assert.equal(o.effort, 'medium');
  assert.equal(o.includePartialMessages, true);
  assert.deepEqual(o.extraArgs, { 'replay-user-messages': null });
  assert.deepEqual(o.settingSources, []);
  assert.equal(o.cwd, '/work');
  assert.equal(o.hooks, ctx.hooks);
  // Nobody but Claude Code's own policy decides a permission.
  assert.ok(!('canUseTool' in o));
  // Standard mode: nothing of Code Mode is configured.
  assert.ok(!JSON.stringify(o).toLowerCase().includes('code-mode'));
  assert.ok(!JSON.stringify(o).toLowerCase().includes('code_mode'));
});

test('identity first: the whole system prompt as text, on a new and a resumed session', () => {
  const first = 'I am Rewrite.\n\n# This body\n- Engine: the new core.\n\nAppendix';
  for (const session of [['--session-id', 's-1'], ['--resume', 's-1']]) {
    const o = sdkOptions(parse([...base, ...session, '--system-prompt', first]), ctx);
    assert.deepEqual(o.systemPrompt, { type: 'custom', prompt: first, snapshot: false });
    // Every helper is the same being, with the tools of its kind.
    assert.deepEqual(Object.keys(o.agents), ['general-purpose', 'claude', 'Explore', 'Plan', 'web-fetch', 'statusline-setup']);
    for (const helper of Object.values(o.agents)) {
      assert.ok(helper.prompt.startsWith(`${first}\n\n# This task`));
      assert.ok(helper.description);
      assert.ok(!('model' in helper) && !('says' in helper));
    }
    for (const all of ['general-purpose', 'claude']) assert.ok(!('tools' in o.agents[all]) && !('disallowedTools' in o.agents[all]));
    for (const reads of ['Explore', 'Plan']) assert.ok(['Edit', 'Write', 'Agent'].every((t) => o.agents[reads].disallowedTools.includes(t)));
    assert.deepEqual(o.agents['web-fetch'].tools, ['WebFetch']);
    assert.deepEqual(o.tools, { type: 'preset', preset: 'claude_code' });
  }
});

test('a resumed session; the MCP configuration may be the JSON itself', () => {
  const o = sdkOptions(parse([...base, '--resume', 's-2', '--permission-mode', 'default',
    '--mcp-config', '{"mcpServers":{"daimon":{"type":"stdio","command":"x"}}}']), ctx);
  assert.equal(o.resume, 's-2');
  assert.equal(o.sessionId, undefined);
  assert.equal(o.permissionMode, 'default');
  assert.ok(!('allowedTools' in o));
  assert.ok(!('plugins' in o));
  assert.equal(o.allowDangerouslySkipPermissions, undefined);
  assert.deepEqual(Object.keys(o.mcpServers), ['daimon']);
});

test("the owner's servers with the approval of their tools, and the owner's plugins", () => {
  const mcpServers = { daimon: { type: 'stdio', command: 'x' }, docs: { type: 'http', url: 'https://mcp.example.org/mcp' } };
  const o = sdkOptions(parse([...base, '--resume', 's-2', '--strict-mcp-config', '--mcp-config', JSON.stringify({ mcpServers }),
    '--permission-mode', 'default', '--allowedTools', 'mcp__docs,mcp__drive__drive_search',
    '--plugin-dir', '/p/one', '--plugin-dir', '/p/two']), ctx);
  assert.deepEqual(o.plugins, [{ type: 'local', path: '/p/one' }, { type: 'local', path: '/p/two' }]);
  assert.deepEqual(o.mcpServers, mcpServers);
  assert.equal(o.strictMcpConfig, true);
  assert.deepEqual(o.allowedTools, ['mcp__docs', 'mcp__drive__drive_search']);
});

test("the adapter's flag settings reach the SDK; without them none are given", () => {
  const off = { autoMemoryEnabled: false, autoDreamEnabled: false };
  const o = sdkOptions(parse([...base, '--session-id', 's-3', '--settings', JSON.stringify(off)]), ctx);
  assert.deepEqual(o.settings, off);
  assert.deepEqual(o.settingSources, []);
  assert.ok(!('settings' in sdkOptions(parse([...base, '--session-id', 's-3']), ctx)));
  assert.throws(() => parse([...base, '--settings', '{not json']));
});

test('an unknown argument, or a missing module or executable, stops the bridge', () => {
  assert.throws(() => parse([...base, '--dangerously-skip-permissions']), /unknown argument/);
  assert.throws(() => parse(['--claude-executable', '/bin/claude']), /--agent-sdk-module is required/);
  assert.throws(() => parse(['--agent-sdk-module', '/sdk.mjs']), /--claude-executable is required/);
  assert.throws(() => parse([...base, '--model']), /needs a value/);
});

test('the version mode needs only the executable and ignores the cache key', () => {
  const o = parse(['--version', '--claude-executable', '/bin/claude', '--version-key', '/state']);
  assert.equal(o.version, true);
  assert.equal(o.executable, '/bin/claude');
});

// The bridge as a process (review of #1674). The SDK is the stand-in, or the
// official one when CLAUDE_AGENT_SDK_MODULE names it; Claude is the native
// fixture. STUB is a fault-injection SDK: no Claude, only frames.

const at = (p) => fileURLToPath(new URL(p, import.meta.url));
const FIXTURES = '../../tests/native_fixtures/';
const SDK = process.env.CLAUDE_AGENT_SDK_MODULE || at(`${FIXTURES}fake_agent_sdk.mjs`);

function bridge(sdk = SDK, script = at('./agent-sdk-bridge.mjs')) {
  const state = mkdtempSync(join(folders, 'bridge-state-'));
  const cwd = mkdtempSync(join(folders, 'bridge-ws-'));
  const child = spawn(process.execPath, [script, '--agent-sdk-module', sdk,
    '--claude-executable', at(`${FIXTURES}claude_sdk_cli`), '--session-id', '11111111-1111-4111-8111-111111111111',
    '--permission-mode', 'bypassPermissions'],
  { cwd, env: { PATH: process.env.PATH, DAIMON_FIXTURE_STATE: state } });
  const frames = [];
  let rest = '';
  let errors = '';
  child.stdout.setEncoding('utf8').on('data', (d) => {
    const lines = (rest + d).split('\n');
    rest = lines.pop();
    frames.push(...lines.map((l) => JSON.parse(l)));
  });
  child.stderr.on('data', (d) => { errors += d; });
  const exit = new Promise((r) => { child.on('close', (code) => r(code)); });
  return {
    child, frames, exit, state,
    get rest() { return rest; },
    get errors() { return errors; },
    send: (...v) => child.stdin.write(v.map((x) => `${JSON.stringify(x)}\n`).join('')),
    async until(what, find, ms = 15_000) {
      for (const end = Date.now() + ms; Date.now() < end;) {
        const f = frames.find(find);
        if (f) return f;
        await sleep(10);
      }
      throw new Error(`no ${what}; got ${JSON.stringify(frames).slice(-600)} ${errors.slice(-600)}`);
    },
    async open() {
      this.send({ type: 'control_request', request_id: 'init', request: { subtype: 'initialize' } });
      await this.until('initialize', (f) => f.response?.request_id === 'init');
    },
    history: () => JSON.parse(readFileSync(join(state, 'native-11111111-1111-4111-8111-111111111111.json'))).history,
  };
}
const user = (uuid, text) => ({ type: 'user', uuid, message: { role: 'user', content: [{ type: 'text', text }] } });
const stop = (id) => ({ type: 'control_request', request_id: id, request: { subtype: 'interrupt' } });
const uuid = (n) => `00000000-0000-4000-8000-00000000000${n}`;
const answer = (f) => ({ type: 'control_response', response: { subtype: 'success', request_id: f.request_id, response: {} } });
const isHook = (name) => (f) => f.request?.callback_id === name;

// A release runs the bridge through a symlink (releases/daimon-core/current
// -> the release): Node resolves the module to its real path while argv[1]
// keeps the link. The bridge still runs as a program, without
// --preserve-symlinks-main.
function throughSymlink() {
  const releases = mkdtempSync(join(folders, 'bridge-releases-'));
  symlinkSync(dirname(at('./agent-sdk-bridge.mjs')), join(releases, 'current'));
  return join(releases, 'current', 'agent-sdk-bridge.mjs');
}

test('through a symlink, the version mode prints the version', () => {
  const printed = execFileSync(process.execPath, [throughSymlink(), '--version',
    '--claude-executable', at(`${FIXTURES}claude_sdk_cli`)], { encoding: 'utf8' });
  assert.notEqual(printed.trim(), '');
  assert.equal(printed, execFileSync(at(`${FIXTURES}claude_sdk_cli`), ['--version'], { encoding: 'utf8' }));
});

test('through a symlink, the bridge runs a turn', async () => {
  const b = bridge(SDK, throughSymlink());
  await b.open();
  b.send(user(uuid(1), 'hello'));
  b.send(answer(await b.until('prompt hook', isHook('prompt'))));
  b.send(answer(await b.until('stop hook', isHook('stop'))));
  await b.until('result', (f) => f.type === 'result' && f.user_message_uuid === uuid(1));
  b.child.stdin.end();
  assert.equal(await b.exit, 0, b.errors);
  assert.deepEqual(b.history().map((h) => h.text), ['hello']);
});

test('a Stop in the same write as a prompt: the prompt never runs, and is named', async () => {
  const b = bridge();
  await b.open();
  b.send(user(uuid(1), 'never [fixture:hold]'), stop('i'));
  const r = await b.until('the answer to the Stop', (f) => f.response?.request_id === 'i');
  assert.deepEqual(r.response.response, { still_queued: [], cancelled: [uuid(1)] });
  // What follows the Stop runs.
  b.send(user(uuid(2), 'after'));
  b.send(answer(await b.until('prompt hook', isHook('prompt'))));
  b.send(answer(await b.until('stop hook', isHook('stop'))));
  await b.until('result', (f) => f.type === 'result' && f.user_message_uuid === uuid(2));
  b.child.stdin.end();
  assert.equal(await b.exit, 0);
  assert.deepEqual(b.history().map((h) => h.text), ['after']);
});

test('a Stop with a queued steer answers before the result, and names the steer', async () => {
  const b = bridge();
  await b.open();
  b.send(user(uuid(1), 'work [fixture:hold]'));
  b.send(answer(await b.until('prompt hook', isHook('prompt'))));
  await b.until('a draft', (f) => f.type === 'stream_event');
  b.send(user(uuid(2), 'queued'), stop('i'));
  await b.until('result', (f) => f.type === 'result');
  const i = b.frames.findIndex((f) => f.response?.request_id === 'i');
  assert.deepEqual(b.frames[i].response.response.cancelled, [uuid(2)]);
  assert.ok(i < b.frames.findIndex((f) => f.type === 'result'));
  b.child.stdin.end();
  await b.exit;
  assert.deepEqual(b.history().map((h) => h.text), ['work [fixture:hold]']);
});

test('end of input with a hook unanswered: it settles, and the turn gives its result', async () => {
  const b = bridge();
  await b.open();
  b.send(user(uuid(1), 'hello'));
  await b.until('prompt hook', isHook('prompt'));
  b.child.stdin.end(); // this hook is unanswered, the stop hook comes after the end
  assert.equal(await b.exit, 0, b.errors);
  assert.ok(b.frames.some(isHook('stop')));
  assert.equal(b.frames.at(-1).type, 'result');
});

test('a cut last line of input is an error, not silence', async () => {
  const b = bridge();
  await b.open();
  b.child.stdin.end('{"type":"user","mess');
  assert.equal(await b.exit, 1);
  assert.match(b.errors, /malformed input/);
  assert.deepEqual(b.history(), []);
});

test('SIGTERM to the bridge ends Claude', async () => {
  const b = bridge();
  await b.open();
  const claude = Number(readFileSync(join(b.state, 'claude.pid')));
  b.child.kill('SIGTERM');
  await b.exit;
  await sleep(200);
  const stat = `/proc/${claude}/stat`;
  if (existsSync('/proc/self/stat')) assert.ok(!existsSync(stat) || / Z /.test(readFileSync(stat, 'utf8')));
});

for (const end of ['', 'throw new Error("stub broke");']) {
  test(`a slow reader gets every frame, whole${end ? ', also when the SDK fails' : ''}`, async () => {
    const stub = join(mkdtempSync(join(folders, 'bridge-stub-')), 'sdk.mjs');
    writeFileSync(stub, `export const query = () => ({
      initializationResult: async () => ({}),
      async* [Symbol.asyncIterator]() {
        yield { type: 'assistant', text: 'x'.repeat(1 << 20) };
        yield { type: 'result', subtype: 'success' };
        ${end}
      } });`);
    const b = bridge(stub);
    b.child.stdout.pause();
    await sleep(1_000);
    b.child.stdout.resume();
    assert.equal(await b.exit, end ? 1 : 0);
    assert.equal(b.rest, '');
    assert.deepEqual(b.frames.map((f) => f.type), ['assistant', 'result']);
    assert.equal(b.frames[0].text.length, 1 << 20);
  });
}

test('a blocking wait is capped, and one that was cut is refused until the turn ends', async () => {
  const guard = waitGuard(true);
  const [before, after] = [guard.hooks.PreToolUse, guard.hooks.PostToolUse].map(([{ hooks: [f] }]) => f);
  const bash = (command, more = {}) => ({ tool_name: 'Bash', tool_input: { command, ...more } });
  const loop = 'until curl -s x; do sleep 5; done';
  assert.deepEqual(await before(bash('cargo test', { timeout: 600_000 })), {});
  assert.deepEqual(await before(bash(loop, { timeout: 600_000, run_in_background: true })), {});
  const capped = (await before(bash(loop, { timeout: 600_000 }))).hookSpecificOutput;
  assert.deepEqual(capped.updatedInput, { command: loop, timeout: 120_000 });
  // In a mode that asks, it approves nothing.
  assert.deepEqual(await waitGuard(false).hooks.PreToolUse[0].hooks[0](bash(loop, { timeout: 600_000 })), {});
  await after({ ...bash(loop), duration_ms: 900 });
  assert.deepEqual(await before(bash(loop)), {});
  await after({ ...bash(loop), duration_ms: 120_000 });
  assert.equal((await before(bash(loop))).hookSpecificOutput.permissionDecision, 'deny');
  guard.turnEnded();
  assert.deepEqual(await before(bash(loop)), {});
});
