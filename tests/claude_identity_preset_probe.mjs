// Inspect the selected native Claude Code preset without any provider traffic.
// Run the same probe after upgrading the selected CLI or SDK and compare digests.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';

const [sdkPath, binary, baseline] = process.argv.slice(2);
assert(sdkPath && binary, 'Pass the selected SDK module and Claude Code executable');
const { query } = await import(pathToFileURL(sdkPath));
const cwd = await mkdtemp(join(tmpdir(), 'claude-identity-preset-'));
const version = execFileSync(binary, ['--version'], { encoding: 'utf8' }).split(' ')[0];
let observed;
const server = createServer(async (req, res) => {
  try {
    assert.equal(req.method, 'POST');
    assert(req.url.startsWith('/v1/messages'));
    const input = [];
    for await (const chunk of req) input.push(chunk);
    const body = JSON.parse(Buffer.concat(input));
    const system = (Array.isArray(body.system) ? body.system : [{ text: body.system }])
      .map(block => block.text);
    observed = system.filter(part => !part.startsWith('x-anthropic-billing-header:'))
      .map(part => part.replaceAll(cwd, '<workspace>'));
    const events = [
      ['message_start', { message: { id: 'msg_fixture', type: 'message', role: 'assistant',
        model: body.model, content: [], stop_reason: null, stop_sequence: null,
        usage: { input_tokens: 1, output_tokens: 1 } } }],
      ['content_block_start', { index: 0, content_block: { type: 'text', text: '' } }],
      ['content_block_delta', { index: 0, delta: { type: 'text_delta', text: 'fixture' } }],
      ['content_block_stop', { index: 0 }],
      ['message_delta', { delta: { stop_reason: 'end_turn', stop_sequence: null },
        usage: { output_tokens: 1 } }],
      ['message_stop', {}],
    ];
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    res.end(events.map(([type, value]) => `event: ${type}\ndata: ${JSON.stringify({ type, ...value })}\n\n`).join(''));
  } catch {
    res.writeHead(400).end();
  }
});
try {
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const selected = query({ prompt: 'Return the fixture result.', options: {
    cwd, pathToClaudeCodeExecutable: binary, maxTurns: 1, persistSession: false,
    model: 'claude-sonnet-4-5', settingSources: [], strictMcpConfig: true, tools: [],
    abortController: (() => {
      const controller = new AbortController();
      const signal = AbortSignal.timeout(25_000);
      signal.addEventListener('abort', () => controller.abort(), { once: true });
      return controller;
    })(),
    env: { PATH: '/usr/bin:/bin', HOME: cwd, CLAUDE_CONFIG_DIR: cwd,
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', CLAUDE_CODE_GOAL_CHECKIN_MINUTES: '0',
      ANTHROPIC_BASE_URL: `http://127.0.0.1:${server.address().port}`, ANTHROPIC_API_KEY: 'fixture-only' },
    systemPrompt: { type: 'preset', preset: 'claude_code', snapshot: false },
  } });
  try {
    for await (const event of selected) {
      if (event.type === 'result') assert.equal(event.subtype, 'success');
    }
  } finally {
    selected.close();
  }
  assert(observed?.length && observed.some(part => part.includes('Claude Code')));
  const sha256 = createHash('sha256').update(JSON.stringify(observed)).digest('hex');
  console.log(JSON.stringify({ version, sha256 }));
  if (baseline) assert.equal(sha256, baseline, 'Claude Code preset changed; review operative guidance and rerun the canary fixture');
} finally {
  server.closeAllConnections();
  await new Promise(resolve => server.close(resolve));
  await rm(cwd, { recursive: true, force: true });
}
