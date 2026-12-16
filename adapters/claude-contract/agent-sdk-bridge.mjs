#!/usr/bin/env node
// The `agent-sdk` profile of the Claude contract adapter (#1628): Claude in
// standard mode (no Code Mode) driven by the official Agent SDK.
//
// The adapter speaks to this bridge exactly as it speaks to Claude Code in
// stream-JSON mode (the `sdk` profile): user messages and control requests
// in, the native messages out, one JSON object per line. The bridge runs the
// SDK's `query()` with streaming input and maps:
//
//   adapter -> bridge                 bridge -> SDK
//   {type:"user"}                     the next streamed user message
//   control_request initialize        answered once the SDK initialized
//   control_request interrupt         query.interrupt()
//   control_response                  the answer to a hook or tool callback
//
//   SDK -> bridge                     bridge -> adapter
//   Stop / UserPromptSubmit hooks     control_request hook_callback ("stop", "prompt")
//   canUseTool                        control_request can_use_tool
//   every native message              written as is
//
// usage: agent-sdk-bridge.mjs --agent-sdk-module PATH --claude-executable PATH [claude arguments]
//        agent-sdk-bridge.mjs --version --claude-executable PATH
//
// The claude arguments are the ones the adapter builds for the `sdk` profile
// (session, MCP configuration, permission mode, identity, model, effort);
// each becomes the corresponding SDK option. An argument it does not know
// stops the bridge before anything starts.

import { execFile } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

const STREAM_FLAGS = new Set(['-p', '--verbose', '--replay-user-messages', '--include-partial-messages',
  '--strict-mcp-config']);
const STREAM_VALUES = new Set(['--input-format', '--output-format']);

export function parse(argv) {
  const o = { flags: new Set() };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    const value = () => {
      if (i + 1 >= argv.length) throw new Error(`${a} needs a value`);
      i += 1;
      return argv[i];
    };
    switch (a) {
      case '--agent-sdk-module': o.module = value(); break;
      case '--claude-executable': o.executable = value(); break;
      case '--version': o.version = true; break;
      // A path whose identity belongs to the version (the adapter's version
      // cache keys on its version arguments' files); not used here.
      case '--version-key': value(); break;
      case '--session-id': o.sessionId = value(); break;
      case '--resume': o.resume = value(); break;
      case '--mcp-config': o.mcpConfig = value(); break;
      case '--permission-mode': o.permissionMode = value(); break;
      case '--append-system-prompt': o.append = value(); break;
      case '--model': o.model = value(); break;
      case '--effort': o.effort = value(); break;
      default:
        if (STREAM_FLAGS.has(a)) o.flags.add(a);
        else if (STREAM_VALUES.has(a)) value();
        else throw new Error(`unknown argument ${a}`);
    }
  }
  if (!o.executable) throw new Error('--claude-executable is required');
  if (!o.version && !o.module) throw new Error('--agent-sdk-module is required');
  return o;
}

/** The SDK options for the parsed arguments (standard mode, no Code Mode). */
export function sdkOptions(o, { hooks, canUseTool, cwd, env }) {
  const mcpServers = o.mcpConfig
    ? JSON.parse(o.mcpConfig.trimStart().startsWith('{') ? o.mcpConfig : readFileSync(o.mcpConfig, 'utf8')).mcpServers ?? {}
    : {};
  const bypass = o.permissionMode === 'bypassPermissions';
  return {
    cwd,
    env,
    pathToClaudeCodeExecutable: o.executable,
    ...(o.resume ? { resume: o.resume } : o.sessionId ? { sessionId: o.sessionId } : {}),
    ...(o.model ? { model: o.model } : {}),
    ...(o.effort ? { effort: o.effort } : {}),
    systemPrompt: { type: 'preset', preset: 'claude_code', ...(o.append ? { append: o.append } : {}) },
    tools: { type: 'preset', preset: 'claude_code' },
    mcpServers,
    strictMcpConfig: true,
    ...(o.permissionMode ? { permissionMode: o.permissionMode } : {}),
    ...(bypass ? { allowDangerouslySkipPermissions: true } : {}),
    includePartialMessages: true,
    // The adapter acknowledges an input by its replay, as in stream-JSON mode.
    extraArgs: { 'replay-user-messages': null },
    settingSources: [],
    hooks,
    canUseTool,
  };
}

function version(o) {
  execFile(o.executable, ['--version'], { env: process.env }, (error, stdout) => {
    if (error) {
      process.stderr.write(`${error.message}\n`);
      process.exit(1);
    }
    process.stdout.write(stdout);
  });
}

async function run(o) {
  const out = (v) => process.stdout.write(`${JSON.stringify(v)}\n`);
  const pending = new Map();
  let n = 0;
  // The SDK runs a hook or tool callback as soon as its control request
  // arrives, while the messages before it may still wait in the query's
  // queue. Every message already received is written first: the adapter
  // must see a turn's answer before its Stop hook (order kept as in
  // stream-JSON mode). The queue drains in microtasks; one macrotask turn
  // lets it.
  const settle = () => new Promise((r) => { setImmediate(r); });
  const ask = async (request) => {
    await settle();
    return new Promise((resolve) => {
    n += 1;
    const id = `bridge-${n}`;
    pending.set(id, resolve);
    out({ type: 'control_request', request_id: id, request });
    });
  };
  const hook = (callback) => async (input) => (await ask({ subtype: 'hook_callback', callback_id: callback, input })) ?? {};
  const hooks = {
    Stop: [{ hooks: [hook('stop')] }],
    UserPromptSubmit: [{ hooks: [hook('prompt')] }],
  };
  const canUseTool = async (toolName, input) => (await ask({ subtype: 'can_use_tool', tool_name: toolName, input }))
    ?? { behavior: 'allow', updatedInput: input };

  // Streaming input: the adapter's user messages, until its input closes.
  const queue = [];
  let wake = null;
  let closed = false;
  const push = (m) => { queue.push(m); if (wake) { wake(); wake = null; } };
  async function* prompt() {
    for (;;) {
      if (queue.length) { yield queue.shift(); continue; }
      if (closed) return;
      await new Promise((r) => { wake = r; });
    }
  }

  const sdk = await import(pathToFileURL(o.module));
  const q = sdk.query({
    prompt: prompt(),
    options: sdkOptions(o, { hooks, canUseTool, cwd: process.cwd(), env: process.env }),
  });

  const respond = (id, response) => out({ type: 'control_response',
    response: { subtype: 'success', request_id: id, response } });
  const fail = (id, error) => out({ type: 'control_response',
    response: { subtype: 'error', request_id: id, error: String(error?.message ?? error) } });

  const lines = createInterface({ input: process.stdin });
  lines.on('line', (line) => {
    let m;
    try { m = JSON.parse(line); } catch { return; }
    if (m.type === 'user') {
      push({ type: 'user', message: m.message, parent_tool_use_id: m.parent_tool_use_id ?? null,
        session_id: m.session_id ?? '' });
    } else if (m.type === 'control_response') {
      const resolve = pending.get(m.response?.request_id);
      if (resolve) {
        pending.delete(m.response.request_id);
        resolve(m.response.subtype === 'success' ? m.response.response : undefined);
      }
    } else if (m.type === 'control_request') {
      const id = m.request_id;
      const sub = m.request?.subtype;
      if (sub === 'initialize') {
        q.initializationResult()
          .then((init) => respond(id, { commands: init?.commands ?? [] }))
          .catch((e) => fail(id, e));
      } else if (sub === 'interrupt') {
        q.interrupt().then(() => respond(id, {})).catch((e) => fail(id, e));
      } else {
        respond(id, {});
      }
    }
  });
  lines.on('close', () => { closed = true; if (wake) { wake(); wake = null; } });

  try {
    for await (const message of q) out(message);
  } catch (e) {
    process.stderr.write(`agent sdk: ${e?.stack ?? e}\n`);
    process.exit(1);
  }
  process.exit(0);
}

const isMain = import.meta.url === pathToFileURL(process.argv[1] ?? '').href;
if (isMain) {
  let o;
  try {
    o = parse(process.argv.slice(2));
  } catch (e) {
    process.stderr.write(`agent-sdk-bridge: ${e.message}\n`);
    process.exit(2);
  }
  if (o.version) version(o);
  else run(o);
}
