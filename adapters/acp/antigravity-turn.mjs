import { spawn } from 'node:child_process';

import { runAcpTurn, validateSessionId } from './turn.mjs';

// The standing identity (at most 8 KiB) with the shared conversation style.
const MAX_SYSTEM_APPEND_BYTES = 16 * 1024;
// The user-facing refusal the installed agy release (1.5.22) carries for an
// exhausted model quota. Its ACP error shape has not been observed, so only
// this exact sentence in a bounded session/prompt error message qualifies.
const QUOTA_REFUSAL = 'You have exhausted your quota on this model.';
const MAX_QUOTA_MESSAGE = 2048;
const UTC_INSTANT = /\b(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d{1,9})?Z\b/g;

/** Classify an agy session/prompt refusal as a provider quota limit, or nothing. */
export function antigravityPromptQuota(error) {
  const message = error?.message;
  if (typeof message !== 'string' || message.length > MAX_QUOTA_MESSAGE
      || !message.includes(QUOTA_REFUSAL)) return undefined;
  // A reset is reported only for one unambiguous RFC 3339 UTC instant.
  const instants = new Set();
  for (const [, year, month, day, hour, minute, second] of message.matchAll(UTC_INSTANT)) {
    const seconds = Date.UTC(+year, +month - 1, +day, +hour, +minute, +second) / 1000;
    const exact = new Date(seconds * 1000);
    if (exact.getUTCFullYear() !== +year || exact.getUTCMonth() !== +month - 1
        || exact.getUTCDate() !== +day || exact.getUTCHours() !== +hour
        || exact.getUTCMinutes() !== +minute || exact.getUTCSeconds() !== +second) return { window: 'provider_tier' };
    instants.add(seconds);
  }
  const [reset] = instants;
  return {
    window: 'provider_tier',
    ...(instants.size === 1 && reset > 0 && reset <= 253402300799 ? { resets_at: reset } : {}),
  };
}

const MAX_USAGE_BYTES = 64 * 1024;
const USAGE_DEADLINE_MS = 8_000;

function modelKey(value) {
  return typeof value === 'string'
    ? value.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') : '';
}

/**
 * The quota group of the selected model in `agy usage --json` (agy 1.5.22):
 * `command.data.groups[]`, each naming its models in its description and
 * carrying buckets with `remaining_fraction` and `reset_time`. Exactly one
 * group must name the model; otherwise nothing is known.
 */
export function agyModelGroup(usage, model) {
  const groups = usage?.status === 'SUCCESS' && usage?.command?.name === 'usage'
    ? usage.command.data?.groups : undefined;
  const key = modelKey(model);
  if (!Array.isArray(groups) || !key) return undefined;
  const matches = groups.filter(group => {
    const listed = typeof group?.description === 'string'
      ? group.description.replace(/^[^:]*:/, '').split(',') : [];
    return listed.some(name => modelKey(name) === key);
  });
  if (matches.length !== 1) return undefined;
  const buckets = matches[0].buckets;
  if (!Array.isArray(buckets) || !buckets.length || !buckets.every(bucket =>
    typeof bucket?.remaining_fraction === 'number' && Number.isFinite(bucket.remaining_fraction)
      && typeof bucket.reset_time === 'string' && Number.isFinite(Date.parse(bucket.reset_time)))) {
    return undefined;
  }
  return matches[0];
}

/** The reset (UTC seconds) of the selected model's exhausted quota, or nothing. */
export function agyQuotaReset(usage, model, nowMs = Date.now()) {
  const group = agyModelGroup(usage, model);
  const resets = (group?.buckets ?? [])
    .filter(bucket => bucket.remaining_fraction <= 0)
    .map(bucket => Math.floor(Date.parse(bucket.reset_time) / 1000));
  if (!resets.length || resets.some(reset => reset * 1000 <= nowMs || reset > 253402300799)) return undefined;
  return Math.max(...resets);
}

/** Whether every quota bucket of the selected model's group has allowance left. */
export function agyCapacityAvailable(usage, model) {
  const group = agyModelGroup(usage, model);
  return group !== undefined && group.buckets.every(bucket => bucket.remaining_fraction > 0);
}

/** Read the paired agy account's quota with the model-free `agy usage --json`. */
/** An exact MCP tool name, or a `prefix*` selection for one server's whole tool set. */
export function toolSelected(selected, name) {
  return typeof name === 'string' && selected.some(entry => entry.endsWith('*')
    ? name.startsWith(entry.slice(0, -1)) : entry === name);
}

export async function readAgyUsage({ binary, env, signal }) {
  const deadline = AbortSignal.timeout(USAGE_DEADLINE_MS);
  const child = spawn(binary, ['usage', '--json'], {
    env, stdio: ['ignore', 'pipe', 'ignore'],
    signal: signal ? AbortSignal.any([signal, deadline]) : deadline,
  });
  child.on('error', () => {});
  const chunks = [];
  let bytes = 0;
  for await (const chunk of child.stdout) {
    bytes += chunk.length;
    if (bytes > MAX_USAGE_BYTES) {
      child.kill('SIGKILL');
      return undefined;
    }
    chunks.push(chunk);
  }
  const code = await new Promise(resolve => {
    if (child.exitCode !== null || child.signalCode !== null) resolve(child.exitCode);
    else child.once('close', resolve);
  });
  if (code !== 0) return undefined;
  try {
    return JSON.parse(Buffer.concat(chunks).toString('utf8'));
  } catch {
    return undefined;
  }
}

/** Validate the standing identity text placed at the native system prompt rank. */
export function validSystemPromptAppend(value) {
  return typeof value === 'string' && value.trim().length > 0 && !value.includes('\0')
    && Buffer.byteLength(value) <= MAX_SYSTEM_APPEND_BYTES;
}

function readSelection(state, category) {
  const options = state?.configOptions?.filter(option => option.category === category);
  if (options?.length !== 1 || typeof options[0].id !== 'string') {
    throw new Error('Antigravity did not identify the selected configuration');
  }
  return options[0];
}

const MCP_IDENTIFIER = /^[A-Za-z0-9_-]{1,128}$/;

/**
 * Resolve both eager (`mcp_<server>_<tool>`) and lazy (`call_mcp_tool` with
 * `{ ServerName, ToolName, Arguments }`, used by agy >= 1.5.30) MCP tool calls
 * onto one canonical MCP tool name and argument object, while ensuring a
 * malformed `call_mcp_tool` is never mistaken for an unrestricted native tool.
 */
export function resolveMcpToolCall(toolCall) {
  const name = toolCall?.name;
  if (name === 'call_mcp_tool') {
    const raw = toolCall?.rawInput;
    const server = raw?.ServerName;
    const tool = raw?.ToolName;
    const args = raw?.Arguments;
    if (typeof server !== 'string' || !MCP_IDENTIFIER.test(server)
        || typeof tool !== 'string' || !MCP_IDENTIFIER.test(tool)
        || (args !== undefined && (typeof args !== 'object' || args === null || Array.isArray(args)))) {
      return { name: '', rawInput: undefined, isMcp: true };
    }
    return { name: `mcp_${server}_${tool}`, rawInput: args ?? {}, isMcp: true };
  }
  if (typeof name === 'string' && name.startsWith('mcp_')) {
    return { name, rawInput: toolCall?.rawInput, isMcp: true };
  }
  return { name, rawInput: toolCall?.rawInput, isMcp: false };
}

/** Use the paired agy account for one journaled native turn. */
export async function runAntigravityTurn({
  binary, cwd, env, model, effort, mcpServers = [], nativeSessionId, text, beforeSubmit, signal, interruptSignal, allowedTools = [], instructions, images, onInputAccepted, onToolPermission, allowLongTurn, nativeTools = "sandboxed",
  systemPromptAppend,
}) {
  if (systemPromptAppend !== undefined && !validSystemPromptAppend(systemPromptAppend)) {
    throw new TypeError('Invalid Antigravity system prompt append');
  }
  // agy keeps the append with its native conversation: identical text is not
  // repeated on load, and a changed text is added after the earlier revision.
  const meta = systemPromptAppend === undefined ? {}
    : { _meta: { antigravity: { systemPrompt: { append: systemPromptAppend } } } };
  if (typeof model !== 'string' || !model || typeof effort !== 'string' || !effort) {
    throw new TypeError('Select the Antigravity model and reasoning effort');
  }
  if (!['sandboxed', 'unrestricted'].includes(nativeTools)) throw new TypeError('Invalid Antigravity native tool selection');
  const unrestricted = nativeTools === 'unrestricted';
  const args = ['acp', ...(unrestricted ? [] : ['--sandbox']),
    '--disable-telemetry', '--include-default-customizations=false'];
  const outcome = await runAcpTurn({
    binary, args, cwd, env, text, beforeSubmit, signal, interruptSignal, instructions, images, onInputAccepted, allowLongTurn,
    unavailable: 'antigravity_cli_unavailable',
    openFailure: 'antigravity_cli_session_unconfirmed',
    allowLargeCommandList: true,
    // A loaded history replays earlier file edits in full; a large one must
    // not make the conversation unloadable.
    compactOversizedToolCalls: true,
    promptQuota: antigravityPromptQuota,
    quotaBeforeWork: true,
    async selectPermission({ sessionId, toolCall, options }) {
      if (!Array.isArray(options)) return;
      const selected = kind => options.filter(option => option?.kind === kind
        && typeof option.optionId === 'string' && option.optionId.length > 0 && option.optionId.length <= 128);
      const once = selected('allow_once');
      const resolved = resolveMcpToolCall(toolCall);
      const native = unrestricted && !resolved.isMcp && typeof resolved.name === 'string' && resolved.name.length > 0;
      const permissionCall = resolved.isMcp ? { ...toolCall, name: resolved.name, rawInput: resolved.rawInput } : toolCall;
      if ((native || toolSelected(allowedTools, resolved.name)) && once.length === 1
          && await onToolPermission?.(sessionId, permissionCall) !== false) return once[0].optionId;
      const rejected = selected('reject_once');
      return rejected.length === 1 ? rejected[0].optionId : undefined;
    },
    async openSession(request, initialized) {
      if (initialized.agentInfo?.name !== 'Antigravity ACP Server') {
        throw new Error('Antigravity ACP identity unconfirmed');
      }
      if (systemPromptAppend !== undefined
          && initialized.agentCapabilities?._meta?.antigravity?.systemPrompt?.append !== true) {
        throw new Error('Antigravity system prompt append unavailable');
      }
      let state;
      let sessionId;
      if (nativeSessionId === undefined) {
        state = await request('session/new', { cwd, mcpServers, ...meta });
        sessionId = validateSessionId(state?.sessionId);
      } else {
        sessionId = validateSessionId(nativeSessionId);
        if (initialized.agentCapabilities?.loadSession !== true) {
          throw new Error('Antigravity session load unavailable');
        }
        state = await request('session/load', { cwd, mcpServers, sessionId, ...meta }, update => {
          if (update?.sessionId !== sessionId) {
            throw new Error('Antigravity history came from another session');
          }
        });
        if (!state || ('sessionId' in state && state.sessionId !== sessionId)) {
          throw new Error('Antigravity session load unconfirmed');
        }
      }

      for (const [category, value] of [['model', model], ['thought_level', effort]]) {
        const option = readSelection(state, category);
        if (option.currentValue !== value) {
          state = await request('session/set_config_option', {
            sessionId, configId: option.id, value,
          });
        }
      }
      if (readSelection(state, 'model').currentValue !== model
          || readSelection(state, 'thought_level').currentValue !== effort) {
        throw new Error('Antigravity did not apply the requested model and effort');
      }
      return sessionId;
    },
  });
  // A refusal before work is bound for a continuation only with a known reset:
  // the refusal's own instant, or the exhausted bucket of the selected model
  // in the account's model-free quota read.
  if (outcome?.phase === 'subscription_limited' && outcome.quotaResumeBound === true
      && outcome.limit?.resets_at === undefined) {
    let usage;
    try {
      usage = await readAgyUsage({ binary, env, signal });
    } catch {
      usage = undefined;
    }
    const reset = agyQuotaReset(usage, model);
    if (reset !== undefined) outcome.limit = { ...outcome.limit, resets_at: reset };
  }
  return outcome;
}
