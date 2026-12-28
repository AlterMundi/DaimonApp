// A stand-in for the Agent SDK (`@anthropic-ai/claude-agent-sdk`) in tests,
// for the `agent-sdk` profile of the Claude adapter (#1628). It runs the
// Claude executable with the arguments its options imply, registers the
// hooks with initialize, answers the executable's hook callbacks and yields
// every other message. It follows what the real SDK (0.3.332) does where
// the bridge depends on it:
//
// - arguments are `--key=value`, and the appended system prompt goes with
//   initialize instead;
// - the executable starts through `spawnClaudeCodeProcess`, when given;
// - with hooks, the executable's input stays open after the prompt stream
//   ended, until the running turn gave its result;
// - interrupt is written at once, whatever the prompt stream still holds,
//   and resolves to the executable's receipt;
// - a failed start rejects initializationResult() and the iteration.
//
// The same checks run on the real SDK (tests/core_routes/routes.py). No
// model, no network.

import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

function cliArgs(o) {
  const a = ['--output-format=stream-json', '--verbose', '--input-format=stream-json'];
  if (o.includePartialMessages) a.push('--include-partial-messages');
  if (o.resumeSessionAt) a.push(`--resume-session-at=${o.resumeSessionAt}`);
  if (o.resume) a.push(`--resume=${o.resume}`);
  else if (o.sessionId) a.push(`--session-id=${o.sessionId}`);
  if (o.model) a.push(`--model=${o.model}`);
  if (o.effort) a.push(`--effort=${o.effort}`);
  if (o.canUseTool) a.push('--permission-prompt-tool=stdio');
  if (o.mcpServers) a.push(`--mcp-config=${JSON.stringify({ mcpServers: o.mcpServers })}`);
  if (o.strictMcpConfig) a.push('--strict-mcp-config');
  if (o.disallowedTools) a.push(`--disallowedTools=${o.disallowedTools.join(',')}`);
  if (o.allowedTools?.length) a.push(`--allowedTools=${o.allowedTools.join(',')}`);
  if (o.settingSources) a.push(`--setting-sources=${o.settingSources.join(',')}`);
  if (o.settings) a.push(`--settings=${typeof o.settings === 'string' ? o.settings : JSON.stringify(o.settings)}`);
  for (const p of o.plugins ?? []) a.push('--plugin-dir', p.path);
  if (o.permissionMode) a.push(`--permission-mode=${o.permissionMode}`);
  for (const [k, v] of Object.entries(o.extraArgs ?? {})) a.push(v === null ? `--${k}` : `--${k}=${v}`);
  return a;
}

export function query({ prompt, options }) {
  const start = { command: options.pathToClaudeCodeExecutable, args: cliArgs(options), cwd: options.cwd, env: options.env };
  const child = options.spawnClaudeCodeProcess
    ? options.spawnClaudeCodeProcess({ ...start, signal: new AbortController().signal })
    : spawn(start.command, start.args, { cwd: start.cwd, env: start.env, stdio: ['pipe', 'pipe', 'inherit'] });
  const send = (v) => { if (child.stdin.writable) child.stdin.write(`${JSON.stringify(v)}\n`); };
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
  const init = control({ subtype: 'initialize', hooks: registered,
    ...(options.systemPrompt?.append ? { appendSystemPrompt: options.systemPrompt.append } : {}) });
  let failure = null;
  init.catch((e) => { failure = e; });

  let running = false;
  let runEnded = null;
  (async () => {
    for await (const m of prompt) { running = true; send(m); }
    if (running && callbacks.size) await new Promise((res) => { runEnded = res; });
    child.stdin.end();
  })().catch(() => child.stdin.end());

  const messages = [];
  let wake = null;
  let done = false;
  const stir = () => { if (wake) { wake(); wake = null; } };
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
      let response;
      try {
        if (req.subtype === 'hook_callback') response = await callbacks.get(req.callback_id)(req.input, undefined, {}) ?? {};
        else if (req.subtype === 'can_use_tool' && options.canUseTool) response = await options.canUseTool(req.tool_name, req.input, {});
        else throw new Error(`no answer to ${req.subtype}`);
        send({ type: 'control_response', response: { subtype: 'success', request_id: m.request_id, response } });
      } catch (e) {
        send({ type: 'control_response', response: { subtype: 'error', request_id: m.request_id, error: e.message } });
      }
      return;
    }
    if (m.type === 'result') { running = false; runEnded?.(); }
    messages.push(m);
    stir();
  });
  lines.on('close', () => {
    done = true;
    for (const w of waiting.values()) w.reject(new Error('the executable ended'));
    waiting.clear();
    runEnded?.();
    stir();
  });

  return {
    initializationResult: () => init,
    interrupt: async (o) => {
      const x = await control({ subtype: 'interrupt', ...(o?.cancelQueued ? { cancel_queued: true } : {}) });
      if (!Array.isArray(x?.still_queued)) return undefined;
      return { still_queued: x.still_queued, ...(Array.isArray(x.cancelled) ? { cancelled: x.cancelled } : {}) };
    },
    mcpServerStatus: async () => (await control({ subtype: 'mcp_status' })).mcpServers,
    reconnectMcpServer: async (serverName) => { await control({ subtype: 'mcp_reconnect', serverName }); },
    async* [Symbol.asyncIterator]() {
      for (;;) {
        if (messages.length) { yield messages.shift(); continue; }
        if (done) {
          if (failure) throw failure;
          return;
        }
        await new Promise((res) => { wake = res; });
      }
    },
  };
}
