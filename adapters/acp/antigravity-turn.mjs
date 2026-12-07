import { runAcpTurn, validateSessionId } from './turn.mjs';

const MAX_SYSTEM_APPEND_BYTES = 8 * 1024;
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
  return runAcpTurn({
    binary, args, cwd, env, text, beforeSubmit, signal, interruptSignal, instructions, images, onInputAccepted, allowLongTurn,
    unavailable: 'antigravity_cli_unavailable',
    openFailure: 'antigravity_cli_session_unconfirmed',
    allowLargeCommandList: true,
    promptQuota: antigravityPromptQuota,
    async selectPermission({ sessionId, toolCall, options }) {
      if (!Array.isArray(options)) return;
      const selected = kind => options.filter(option => option?.kind === kind
        && typeof option.optionId === 'string' && option.optionId.length > 0 && option.optionId.length <= 128);
      const once = selected('allow_once');
      const name = toolCall?.name;
      const native = unrestricted && typeof name === 'string' && name.length > 0 && !name.startsWith('mcp_');
      if ((native || allowedTools.includes(name)) && once.length === 1
          && await onToolPermission?.(sessionId, toolCall) !== false) return once[0].optionId;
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
}
