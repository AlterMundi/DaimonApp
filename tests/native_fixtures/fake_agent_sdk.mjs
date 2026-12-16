// A stand-in for the Agent SDK (`@anthropic-ai/claude-agent-sdk`) in CI, for
// the `agent-sdk` profile of the Claude adapter (#1628). Like the real SDK it
// runs `pathToClaudeCodeExecutable` in stream-JSON mode with the arguments
// its options imply, registers the hooks with initialize, answers the
// executable's hook and tool callbacks with the options' callbacks, and
// yields every other message. The executable is the native fixture
// (tests/native_fixtures/claude_sdk_cli), so the bridge is checked end to end
// on the same directives as the `sdk` profile. No model, no network.

import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

function cliArgs(o) {
  const a = ['--output-format', 'stream-json', '--verbose', '--input-format', 'stream-json'];
  if (o.includePartialMessages) a.push('--include-partial-messages');
  if (o.resume) a.push('--resume', o.resume);
  else if (o.sessionId) a.push('--session-id', o.sessionId);
  if (o.model) a.push('--model', o.model);
  if (o.effort) a.push('--effort', o.effort);
  if (o.systemPrompt?.append) a.push('--append-system-prompt', o.systemPrompt.append);
  if (o.mcpServers) a.push('--mcp-config', JSON.stringify({ mcpServers: o.mcpServers }));
  if (o.strictMcpConfig) a.push('--strict-mcp-config');
  if (o.permissionMode) a.push('--permission-mode', o.permissionMode);
  for (const [k, v] of Object.entries(o.extraArgs ?? {})) {
    a.push(`--${k}`);
    if (v !== null) a.push(v);
  }
  return a;
}

export function query({ prompt, options }) {
  const child = spawn(options.pathToClaudeCodeExecutable, cliArgs(options), {
    cwd: options.cwd, env: options.env, stdio: ['pipe', 'pipe', 'inherit'],
  });
  const send = (v) => { if (!child.stdin.destroyed) child.stdin.write(`${JSON.stringify(v)}\n`); };
  const callbacks = new Map();
  const registered = {};
  let k = 0;
  for (const [event, matchers] of Object.entries(options.hooks ?? {})) {
    registered[event] = matchers.map((m) => ({
      matcher: m.matcher ?? null,
      hookCallbackIds: m.hooks.map((h) => { const id = `hook_${k++}`; callbacks.set(id, h); return id; }),
    }));
  }
  const waiting = new Map();
  let r = 0;
  const control = (request) => new Promise((resolve, reject) => {
    r += 1;
    const id = `sdk-${r}`;
    waiting.set(id, { resolve, reject });
    send({ type: 'control_request', request_id: id, request });
  });
  const init = control({ subtype: 'initialize', hooks: registered });
  init.catch(() => {});

  (async () => {
    for await (const m of prompt) send(m);
    child.stdin.end();
  })().catch(() => child.stdin.end());

  const messages = [];
  let wake = null;
  let done = false;
  const deliver = (m) => { messages.push(m); if (wake) { wake(); wake = null; } };
  const lines = createInterface({ input: child.stdout });
  lines.on('line', async (line) => {
    let m;
    try { m = JSON.parse(line); } catch { return; }
    if (m.type === 'control_response') {
      const w = waiting.get(m.response?.request_id);
      if (w) {
        waiting.delete(m.response.request_id);
        if (m.response.subtype === 'success') w.resolve(m.response.response);
        else w.reject(new Error(m.response.error ?? 'error'));
      }
      return;
    }
    if (m.type === 'control_request') {
      const req = m.request ?? {};
      let response = {};
      if (req.subtype === 'hook_callback' && callbacks.has(req.callback_id)) {
        response = await callbacks.get(req.callback_id)(req.input, undefined, {}) ?? {};
      } else if (req.subtype === 'can_use_tool' && options.canUseTool) {
        response = await options.canUseTool(req.tool_name, req.input, {});
      }
      send({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id, response } });
      return;
    }
    deliver(m);
  });
  lines.on('close', () => { done = true; if (wake) { wake(); wake = null; } });

  return {
    initializationResult: () => init,
    interrupt: () => control({ subtype: 'interrupt' }),
    async* [Symbol.asyncIterator]() {
      for (;;) {
        if (messages.length) { yield messages.shift(); continue; }
        if (done) return;
        await new Promise((res) => { wake = res; });
      }
    },
  };
}
