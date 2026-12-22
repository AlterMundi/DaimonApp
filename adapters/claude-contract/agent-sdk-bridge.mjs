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
//   {type:"user", uuid}               the next streamed user message, same uuid
//   control_request initialize        answered once the SDK initialized
//   control_request interrupt         a fence, then query.interrupt() (see `stop`)
//   control_response                  the answer to a hook
//   end of input                      hooks settle, the running turn ends (see `closeInput`)
//
//   SDK -> bridge                     bridge -> adapter
//   Stop / UserPromptSubmit / PreToolUse hooks
//                                     control_request hook_callback ("stop", "prompt", "tool")
//   every native message              written as is, in order
//
// Permissions stay with Claude Code's own policy: no canUseTool is given, so
// a tool that would need to ask is denied, as in the `sdk` profile.
//
// The bridge starts Claude itself (spawnClaudeCodeProcess), so it can stop
// Claude and everything it started. The bridge itself runs under the
// adapter's supervisor, which owns whatever it leaves behind, however it
// ends (adapters/kit/src/child.rs).
//
// usage: agent-sdk-bridge.mjs --agent-sdk-module PATH --claude-executable PATH [claude arguments]
//        agent-sdk-bridge.mjs --version --claude-executable PATH
//
// The claude arguments are the ones the adapter builds for the `sdk` profile
// (session, MCP configuration, permission mode, identity, model, effort,
// flag settings);
// each becomes the corresponding SDK option. An argument it does not know
// stops the bridge before anything starts.

import { execFile, execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { readFileSync, readdirSync, realpathSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { Transform } from 'node:stream';
import { fileURLToPath, pathToFileURL } from 'node:url';

const STREAM_FLAGS = new Set(['-p', '--verbose', '--replay-user-messages', '--include-partial-messages',
  '--strict-mcp-config']);
/** A Stop must be proven within this time, or Claude is terminated: less than
 * the adapter waits before it ends this whole tree (driver/owner.rs). */
const STOP_MS = 3_000;
/** After its input closed, a live turn ends by itself, for as long as the
 * adapter still reads: after CLOSE_INPUT_MS it is told every CLOSE_LOOK_MS,
 * and a write that fails means that nobody owns the turn. With no turn for
 * CLOSE_INPUT_MS Claude's own input is closed too, and for CLOSE_KILL_MS
 * Claude is terminated. */
const CLOSE_LOOK_MS = 250;
const CLOSE_INPUT_MS = 1_000;
const CLOSE_KILL_MS = 8_000;
/** Output waiting for the adapter above this pauses Claude's output. */
const BACKLOG_BYTES = 1 << 20;
const DRAIN_MS = 30_000;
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
      case '--disallowedTools': o.disallowedTools = value().split(','); break;
      case '--allowedTools': o.allowedTools = value().split(','); break;
      case '--plugin-dir': (o.plugins ??= []).push({ type: 'local', path: value() }); break;
      case '--permission-mode': o.permissionMode = value(); break;
      case '--append-system-prompt': o.append = value(); break;
      // Identity first: the standing text replaces Claude Code's own prompt.
      case '--system-prompt': o.system = value(); break;
      case '--model': o.model = value(); break;
      case '--effort': o.effort = value(); break;
      // Flag-layer settings (the adapter's auto-memory choice): JSON.
      case '--settings': o.settings = JSON.parse(value()); break;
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
export function sdkOptions(o, { hooks, cwd, env, spawnClaude }) {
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
    // By default Claude records these words once and a resumed session goes on
    // with the old ones, so the owner's newer identity would not reach it.
    // Identity first gives the whole system prompt as text. A bare string
    // would be recorded once, as a preset is by default: unrecorded, a resumed
    // session takes the owner's newer text too.
    systemPrompt: o.system !== undefined ? { type: 'custom', prompt: o.system, snapshot: false }
      : { type: 'preset', preset: 'claude_code', snapshot: false, ...(o.append ? { append: o.append } : {}) },
    tools: { type: 'preset', preset: 'claude_code' },
    mcpServers,
    strictMcpConfig: true,
    // On Claude's command line, as in the `sdk` profile's configuration file:
    // it holds no secret (only the helper's command, placeholders and paths).
    mcpServersDelivery: 'argv',
    ...(o.disallowedTools ? { disallowedTools: o.disallowedTools } : {}),
    ...(o.allowedTools ? { allowedTools: o.allowedTools } : {}),
    ...(o.permissionMode ? { permissionMode: o.permissionMode } : {}),
    ...(bypass ? { allowDangerouslySkipPermissions: true } : {}),
    includePartialMessages: true,
    // The adapter acknowledges an input by its replay, as in stream-JSON mode.
    extraArgs: { 'replay-user-messages': null },
    // No settings of the seat, the user or the workspace: their hooks, key
    // helpers, environment, instructions and servers conflict with ours (see
    // `start` in src/sdk.rs). The adapter's own flag settings still apply.
    settingSources: [],
    ...(o.settings ? { settings: o.settings } : {}),
    ...(o.plugins ? { plugins: o.plugins } : {}),
    hooks,
    ...(spawnClaude ? { spawnClaudeCodeProcess: spawnClaude } : {}),
  };
}

/** Every process as [pid, parent, group, session]. */
function processes() {
  let pids;
  try {
    pids = readdirSync('/proc').filter((d) => /^\d+$/.test(d));
  } catch { /* no /proc on this system */ }
  if (!pids?.length) {
    return execFileSync('ps', ['-A', '-o', 'pid=,ppid=,pgid='], { encoding: 'utf8' }).trim().split('\n')
      .map((l) => l.trim().split(/\s+/).map(Number)).map(([p, pp, g]) => [p, pp, g, 0]);
  }
  const all = [];
  for (const pid of pids) {
    try {
      const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
      const f = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
      all.push([Number(pid), Number(f[1]), Number(f[2]), Number(f[3])]);
    } catch { /* it ended meanwhile */ }
  }
  return all;
}

/** Kills a process and everything it started, also what runs in a session of
 * its own (Claude's shell tools). All are stopped first, so none can start
 * another while they are being listed. */
export function killTree(root) {
  const found = new Set([root]);
  const signal = (pid, s) => { try { process.kill(pid, s); } catch { /* it ended */ } };
  signal(root, 'SIGSTOP');
  for (let grew = true; grew;) {
    grew = false;
    for (const [pid, ...of] of processes()) {
      if (!found.has(pid) && pid !== process.pid && of.some((x) => found.has(x))) {
        found.add(pid);
        signal(pid, 'SIGSTOP');
        grew = true;
      }
    }
  }
  for (const pid of found) signal(pid, 'SIGKILL');
}

/** Lines to `stream`, one write at a time and in order. */
export function writer(stream, onError) {
  let tail = Promise.resolve();
  let waiting = 0;
  let room = [];
  const line = (v) => {
    const text = `${JSON.stringify(v)}\n`;
    waiting += text.length;
    tail = tail.then(() => new Promise((done) => {
      stream.write(text, (error) => {
        waiting -= text.length;
        if (error) onError(error);
        if (waiting < BACKLOG_BYTES) { room.forEach((r) => r()); room = []; }
        done();
      });
    }));
  };
  return {
    line,
    /** Resolves when everything written so far left this process. */
    drained: () => tail,
    /** Resolves when the backlog is below its limit. */
    room: () => (waiting < BACKLOG_BYTES ? Promise.resolve() : new Promise((r) => { room.push(r); })),
  };
}

const within = (promise, ms, what) => {
  let timer;
  return Promise.race([promise, new Promise((_, no) => {
    timer = setTimeout(() => no(new Error(`${what}: nothing after ${ms} ms`)), ms);
  })]).finally(() => clearTimeout(timer));
};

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
  let claude = null;
  let failed = null; // why the bridge ends with an error
  const note = (text) => process.stderr.write(`agent-sdk-bridge: ${text}\n`);
  const terminate = (why) => {
    failed ??= why;
    note(why);
    // Only while it runs: an ended process's number may be someone else's.
    if (claude?.pid && claude.exitCode === null && claude.signalCode === null) killTree(claude.pid);
  };
  const output = writer(process.stdout, (e) => {
    // The adapter no longer reads: nobody owns this session's answers.
    terminate(`the adapter does not read: ${e.message}`);
    process.exit(1);
  });
  process.stdout.on('error', () => {});
  for (const s of ['SIGTERM', 'SIGINT', 'SIGHUP']) {
    process.on(s, () => { terminate(s); process.exit(1); });
  }
  const out = output.line;

  // Claude's process. Its output passes a gate that holds it while the
  // adapter is behind, so nothing piles up here without bound.
  const spawnClaude = ({ command, args, cwd, env, signal }) => {
    const child = spawn(command, args, { cwd, env, signal, stdio: ['pipe', 'pipe', 'inherit'] });
    claude = child;
    child.stdin.on('error', () => {}); // it ended; its exit is reported
    const gate = new Transform({
      transform(chunk, _, next) { output.room().then(() => next(null, chunk)); },
    });
    child.stdout.pipe(gate);
    child.on('error', () => gate.end());
    return {
      stdin: child.stdin,
      stdout: gate,
      get killed() { return child.killed; },
      get exitCode() { return child.exitCode; },
      get signalCode() { return child.signalCode; },
      kill: (s) => child.kill(s),
      on: (e, f) => child.on(e, f),
      once: (e, f) => child.once(e, f),
      off: (e, f) => child.off(e, f),
    };
  };

  // Hooks. The SDK runs one as soon as its control request arrives, while
  // the messages before it may still wait in the query's queue. Every
  // message already received is written first: the adapter must see a
  // turn's answer before its Stop hook (order kept as in stream-JSON mode).
  // The queue drains in microtasks; one macrotask turn lets it.
  const settle = () => new Promise((r) => { setImmediate(r); });
  const pending = new Map();
  let closed = false;
  let n = 0;
  const hook = (callback) => async (input) => {
    await settle();
    n += 1;
    const id = `bridge-${n}`;
    out({ type: 'control_request', request_id: id, request: { subtype: 'hook_callback', callback_id: callback, input } });
    // Once the input closed nobody answers: no continuation.
    if (closed) return {};
    return new Promise((resolve) => { pending.set(id, resolve); });
  };
  const hooks = {
    PreToolUse: [{ hooks: [hook('tool')] }],
    Stop: [{ hooks: [hook('stop')] }],
    UserPromptSubmit: [{ hooks: [hook('prompt')] }],
  };

  // Streaming input. A message is `queued` here, then handed to the SDK; it
  // is written to Claude once the SDK asks for the next one (`handing`),
  // and it is `unproven` until Claude names it in a replay or a result.
  const queue = [];
  const unproven = new Set();
  // What Claude is doing, from its own messages. A task's end opens a turn
  // that nobody submitted seconds before its first word: Claude says that it
  // runs (`state`), and one that does not say it at least told the task's end
  // (`woken`). After its `idle` that holds nothing of the input, since no turn
  // may follow, but Claude is not ended by a timer then.
  let running = false;
  let state = null;
  let woken = false;
  const alive = () => running || unproven.size > 0 || (state ? state !== 'idle' : woken);
  let handing = null;
  let first = null; // the message that started the latest turn
  let fences = 0;
  let wake = null;
  const stir = () => { if (wake) { wake(); wake = null; } };
  async function* prompt() {
    for (;;) {
      if (fences === 0 && queue.length) {
        const m = queue.shift();
        if (!running && unproven.size === 0) first = m.uuid;
        unproven.add(m.uuid);
        let written;
        handing = new Promise((r) => { written = r; });
        yield m;
        written();
        handing = null;
      } else if (fences === 0 && closed && !alive()) {
        return;
      } else {
        await new Promise((r) => { wake = r; });
      }
    }
  }

  const sdk = await import(pathToFileURL(o.module));
  const q = sdk.query({
    prompt: prompt(),
    options: sdkOptions(o, { hooks, cwd: process.cwd(), env: process.env, spawnClaude }),
  });

  let quiet = null; // resolves when nothing runs and nothing is unproven
  let broken = null; // rejects the same wait: Claude ended
  let ended = false;
  let held = []; // results held back while a Stop is being proven
  let since = Date.now(); // the last sign of a turn
  const observe = (m) => {
    if (m.parent_tool_use_id) return;
    if (m.type === 'system' && m.subtype === 'session_state_changed') {
      state = m.state;
      if (state === 'idle') woken = false;
      since = Date.now();
    }
    if (m.type === 'system' && m.subtype === 'task_notification') { woken = true; since = Date.now(); }
    if (m.type === 'user' && m.isReplay) { unproven.delete(m.uuid); running = true; }
    if (m.type === 'assistant' || m.type === 'stream_event') running = true;
    if (m.type === 'result') {
      running = woken = false;
      since = Date.now();
      for (const u of [m.user_message_uuid, ...(m.user_message_uuids ?? [])]) unproven.delete(u);
    }
  };
  const checkQuiet = () => { if (quiet && !running && unproven.size === 0) quiet(); };

  const respond = (id, response) => out({ type: 'control_response',
    response: { subtype: 'success', request_id: id, response } });
  const fail = (id, error) => out({ type: 'control_response',
    response: { subtype: 'error', request_id: id, error: String(error?.message ?? error) } });

  // Stop. What was not handed to the SDK yet is discarded: it was never
  // sent. What was, is written to Claude before the interrupt; Claude then
  // cancels what it still had queued and names it. The answer lists both
  // (`cancelled`), and comes once Claude runs nothing and every other
  // message is accounted for. A message that Claude keeps, or does not name,
  // would run next: waiting for it is too late, so Claude is terminated at
  // once. Only the interrupted turn's own prompt may still be unnamed: its
  // result names it. If that cannot be established Claude is
  // terminated, and only then is it answered (`terminated`). Input after the
  // Stop waits for it. Hook answers are served meanwhile.
  const stop = async (id, cancelled) => {
    const until = Date.now() + STOP_MS;
    const left = () => Math.max(1, until - Date.now());
    try {
      if (handing) await within(handing, left(), 'writing the input');
      const receipt = await within(q.interrupt({ cancelQueued: true }), left(), 'interrupt');
      await settle();
      for (const u of receipt?.cancelled ?? []) if (unproven.delete(u)) cancelled.push(u);
      const named = Array.isArray(receipt?.cancelled);
      const kept = [...unproven].filter((u) => u !== first || receipt?.still_queued?.includes(u) || (!named && !running));
      if (kept.length) throw new Error(`Claude did not cancel ${kept.length} queued message(s)`);
      await within(new Promise((yes, no) => {
        quiet = yes;
        broken = no;
        checkQuiet();
        if (ended) no(new Error('Claude ended'));
      }), left(), 'ending the turn');
      respond(id, { still_queued: [], cancelled });
      held.forEach(out);
    } catch (e) {
      terminate(`the Stop could not be established (${e.message}); Claude was terminated`);
      // A result held back says nothing more: this answer ends the turn, and
      // the adapter reports it once nothing of Claude is left.
      respond(id, { still_queued: [], cancelled, terminated: true });
    }
    quiet = null;
    broken = null;
    held = [];
    fences -= 1;
    stir();
  };
  let stops = Promise.resolve();

  // End of input: hooks settle without a continuation, and a turn that is
  // alive then, or that Claude opens by itself in that very moment, ends by
  // itself and is reported. Nothing is made up for one that does not end: the
  // adapter ends this whole tree when it wants no more of it.
  const closeInput = () => {
    if (closed) return;
    closed = true;
    for (const resolve of pending.values()) resolve({});
    pending.clear();
    stir();
    const from = Date.now();
    since = from;
    let telling = false;
    setInterval(() => {
      if (alive()) since = Date.now();
      if ((alive() || woken) && !telling && Date.now() - from >= CLOSE_INPUT_MS) {
        telling = true;
        out({ type: 'keep_alive' });
        output.drained().then(() => { telling = false; });
      }
      stir();
      const quietFor = Date.now() - since;
      if (quietFor > CLOSE_INPUT_MS) claude?.stdin.end();
      if (!woken && quietFor > CLOSE_KILL_MS) terminate('Claude did not end after its input closed');
    }, CLOSE_LOOK_MS).unref();
  };

  const lines = createInterface({ input: process.stdin });
  lines.on('line', (line) => {
    if (!line.trim()) return;
    let m;
    try {
      m = JSON.parse(line);
    } catch (e) {
      // A frame was lost: what follows cannot be trusted.
      failed ??= 'malformed input';
      note(`malformed input (${line.length} characters): ${e.message}`);
      lines.close();
      return;
    }
    if (closed) return;
    if (m.type === 'user') {
      queue.push({ type: 'user', message: m.message, parent_tool_use_id: m.parent_tool_use_id ?? null,
        session_id: m.session_id ?? '', uuid: m.uuid ?? randomUUID() });
      stir();
    } else if (m.type === 'control_response') {
      const resolve = pending.get(m.response?.request_id);
      pending.delete(m.response?.request_id);
      resolve?.(m.response.subtype === 'success' ? m.response.response ?? {} : {});
    } else if (m.type === 'control_request') {
      const id = m.request_id;
      const sub = m.request?.subtype;
      if (sub === 'initialize') {
        q.initializationResult()
          .then((init) => respond(id, { commands: init?.commands ?? [] }))
          .catch((e) => fail(id, e));
      } else if (sub === 'interrupt') {
        fences += 1;
        const unsent = queue.splice(0).map((x) => x.uuid);
        stops = stops.then(() => stop(id, unsent));
      } else {
        fail(id, `unsupported request ${sub}`);
      }
    }
  });
  lines.on('close', closeInput);

  try {
    // Read at once and written in order; the gate above bounds the backlog.
    for await (const message of q) {
      observe(message);
      if (message.type === 'result' && fences > 0) held.push(message);
      else out(message);
      checkQuiet();
      stir();
    }
  } catch (e) {
    failed ??= 'the Agent SDK ended with an error';
    process.stderr.write(`agent sdk: ${e?.stack ?? e}\n`);
  }
  // Claude ended; a Stop in progress is answered first.
  ended = true;
  broken?.(new Error('Claude ended'));
  await stops;
  lines.close();
  process.stdin.destroy();
  await within(output.drained(), DRAIN_MS, 'writing the last frames').catch((e) => { failed ??= e.message; note(e.message); });
  process.exit(failed ? 1 : 0);
}

// Run as a program, also through a symlink (releases/daimon-core/current/...):
// Node resolves this module to its real path, while argv[1] keeps the path
// it was started with, so the two are compared as real paths.
function startedAsProgram() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

const isMain = startedAsProgram();
if (isMain) {
  let o;
  try {
    o = parse(process.argv.slice(2));
  } catch (e) {
    process.stderr.write(`agent-sdk-bridge: ${e.message}\n`);
    process.exit(2);
  }
  if (o.version) version(o);
  else {
    run(o).catch((e) => {
      process.stderr.write(`agent-sdk-bridge: ${e?.stack ?? e}\n`);
      process.exit(1);
    });
  }
}
