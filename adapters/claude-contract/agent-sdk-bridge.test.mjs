// The Agent SDK bridge of the Claude contract adapter (#1628): the adapter's
// stream-JSON arguments become SDK options in standard mode (no Code Mode),
// and an argument it does not know stops it before anything starts.

import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { parse, sdkOptions } from './agent-sdk-bridge.mjs';

const base = ['--agent-sdk-module', '/sdk/index.mjs', '--claude-executable', '/bin/claude',
  '-p', '--input-format', 'stream-json', '--output-format', 'stream-json', '--verbose',
  '--replay-user-messages', '--include-partial-messages'];
const ctx = { hooks: { Stop: [] }, canUseTool: async () => ({}), cwd: '/work', env: { HOME: '/h' } };

test('a new session in standard mode, with the identity appended', () => {
  const dir = mkdtempSync(join(tmpdir(), 'bridge-'));
  const mcp = join(dir, 'mcp.json');
  writeFileSync(mcp, JSON.stringify({ mcpServers: { daimon: { type: 'stdio', command: '/bin/mcp', args: [] } } }));
  const o = sdkOptions(parse([...base, '--session-id', 's-1', '--strict-mcp-config', '--mcp-config', mcp,
    '--permission-mode', 'bypassPermissions', '--append-system-prompt', 'I am Rewrite',
    '--model', 'claude-opus-5-5', '--effort', 'medium']), ctx);
  assert.equal(o.sessionId, 's-1');
  assert.equal(o.resume, undefined);
  assert.equal(o.pathToClaudeCodeExecutable, '/bin/claude');
  assert.deepEqual(o.systemPrompt, { type: 'preset', preset: 'claude_code', append: 'I am Rewrite' });
  assert.deepEqual(o.tools, { type: 'preset', preset: 'claude_code' });
  assert.deepEqual(Object.keys(o.mcpServers), ['daimon']);
  assert.equal(o.strictMcpConfig, true);
  assert.equal(o.permissionMode, 'bypassPermissions');
  assert.equal(o.allowDangerouslySkipPermissions, true);
  assert.equal(o.model, 'claude-opus-5-5');
  assert.equal(o.effort, 'medium');
  assert.equal(o.includePartialMessages, true);
  assert.deepEqual(o.extraArgs, { 'replay-user-messages': null });
  assert.deepEqual(o.settingSources, []);
  assert.equal(o.cwd, '/work');
  assert.equal(o.hooks, ctx.hooks);
  // Standard mode: nothing of Code Mode is configured.
  assert.ok(!JSON.stringify(o).toLowerCase().includes('code-mode'));
  assert.ok(!JSON.stringify(o).toLowerCase().includes('code_mode'));
});

test('a resumed session; the MCP configuration may be the JSON itself', () => {
  const o = sdkOptions(parse([...base, '--resume', 's-2', '--permission-mode', 'default',
    '--mcp-config', '{"mcpServers":{"daimon":{"type":"stdio","command":"x"}}}']), ctx);
  assert.equal(o.resume, 's-2');
  assert.equal(o.sessionId, undefined);
  assert.equal(o.permissionMode, 'default');
  assert.equal(o.allowDangerouslySkipPermissions, undefined);
  assert.deepEqual(Object.keys(o.mcpServers), ['daimon']);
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
