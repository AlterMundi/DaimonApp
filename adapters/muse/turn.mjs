import { spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { addAbortListener } from 'node:events';
import { createReadStream } from 'node:fs';
import { isAbsolute } from 'node:path';
import { createInterface } from 'node:readline';
import { frames, UUID, writeFrame } from '../worker-pipes.mjs';

export function museCommandId() {
  const bytes = randomBytes(16);
  bytes.writeUIntBE(Date.now(), 0, 6);
  bytes[6] = (bytes[6] & 0x0f) | 0x70;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const raw = bytes.toString('hex');
  return [raw.slice(0, 8), raw.slice(8, 12), raw.slice(12, 16),
    raw.slice(16, 20), raw.slice(20)].join('-');
}

const COMMAND = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const MAX_TEXT = 16 * 1024;
const MAX_SYSTEM_APPEND_BYTES = 8 * 1024;

/** Validate the standing identity text placed at Muse's system prompt rank. */
export function validSystemPromptAppend(value) {
  return typeof value === 'string' && value.trim().length > 0 && !value.includes('\0')
    && Buffer.byteLength(value) <= MAX_SYSTEM_APPEND_BYTES;
}

/**
 * Read back the system prompt append that Muse recorded for one native run.
 * The host writes a durable `runtime.session.metadata` record with the
 * effective `system_prompt_append` before the run starts. Returns the text in
 * effect when the run started, or undefined when the log has no such record.
 */
export async function readSystemPromptAppend(path, runId) {
  if (typeof path !== 'string' || !isAbsolute(path) || !UUID.test(runId ?? '')) {
    throw new TypeError('Durable Muse session log required');
  }
  const lines = createInterface({ input: createReadStream(path, { encoding: 'utf8' }), crlfDelay: Infinity });
  let current;
  try {
    for await (const line of lines) {
      if (!line.includes('runtime.session')) continue;
      const entry = JSON.parse(line);
      // Transactions retain their records as nested JSON children.
      const records = Array.isArray(entry?.children)
        ? entry.children.map(child => JSON.parse(child.record_json)) : [entry];
      for (const record of records) {
        const payload = record?.payload;
        if (record?.payload_type === 'runtime.session.metadata') {
          const append = payload?.record?.system_prompt_append;
          if (append !== undefined) current = typeof append?.text === 'string' ? append.text : undefined;
        } else if (record?.payload_type === 'runtime.session' && payload?.kind === 'run'
            && payload.run_id === runId && payload.event?.kind === 'started') {
          return current;
        }
      }
    }
  } finally {
    lines.close();
  }
  return undefined;
}

function openHost({ binary, cwd, env, provider, model, unrestricted, stop, systemPromptAppend }) {
  const args = ['serve', '--provider', provider, '--disable-request-user-input'];
  // The highest instruction rank Muse exposes to a client: appended to the
  // provider's base (system) instructions for every run this host serves.
  if (systemPromptAppend !== undefined) {
    args.push('-c', `run.system_prompt_append=${JSON.stringify(systemPromptAppend)}`);
  }
  if (provider === 'meta') args.push('--model', model, '--contributor-mode', 'on');
  if (unrestricted) args.push('--disable-sandbox', '--trust-workspace');
  else if (provider === 'echo') args.push('--disable-write', '--disable-shell');
  const child = spawn(binary, args, { cwd, env, stdio: ['pipe', 'pipe', 'ignore'] });
  child.on('error', () => {});
  child.stdin.on('error', () => {});
  const closed = new Promise(resolve => child.once('close', resolve));
  const cancellation = addAbortListener(stop, () => child.kill('SIGTERM'));
  const messages = frames(child.stdout);
  let nextId = 0;
  async function send(packet) {
    await writeFrame(child.stdin, { jsonrpc: '2.0', ...packet }, stop);
  }
  async function receive() {
    stop.throwIfAborted();
    const { done, value } = await messages.next();
    if (done || value.jsonrpc !== '2.0') throw new Error('MSP response unconfirmed');
    return value;
  }
  async function request(method, params, onEvent = () => {}) {
    const id = ++nextId;
    await send({ id, method, params });
    for (;;) {
      const response = await receive();
      if (typeof response.method === 'string') {
        if (Object.hasOwn(response, 'id')) throw new Error('Unexpected Muse host request');
        onEvent(response);
        continue;
      }
      if (response.id !== id || !Object.hasOwn(response, 'result') || 'error' in response) {
        throw new Error('MSP operation unconfirmed');
      }
      return response.result;
    }
  }
  async function initialize() {
    const hello = await request('initialize', {
      clientInfo: { name: 'daimon_gateway', version: '1' },
      ...(provider === 'meta' ? { capabilities: { experimentalApi: true } } : {}),
    });
    if (hello.schema?.version !== 1 || hello.sessionDurability !== 'durable') {
      throw new Error('MSP v1 durable session host required');
    }
    await send({ method: 'initialized' });
    return hello;
  }
  async function close() {
    cancellation[Symbol.dispose]();
    child.stdin.end();
    child.stdout.destroy();
    const cleanup = setTimeout(() => child.kill('SIGKILL'), 750);
    try { await closed; }
    finally { clearTimeout(cleanup); }
  }
  return { initialize, request, receive, close };
}

/** Query the selected subscription on an MSP host without opening a session. */
export async function observeMuseCapacity(profile, signal = AbortSignal.timeout(8_000)) {
  if (profile.provider !== 'meta') return null;
  const since = Date.now();
  const host = openHost({ ...profile, stop: signal, unrestricted: false });
  try {
    const hello = await host.initialize();
    if (hello.experimentalApi !== true) return null;
    const account = await host.request('account/read', {});
    if (account?.state !== 'accountLogin' || account.credentialRequired !== true) return null;
    const { usage } = await host.request('usage/refresh', {});
    const now = Date.now();
    if (!Number.isSafeInteger(usage?.observedAtMs)
        || usage.observedAtMs < since || usage.observedAtMs > now) return null;
    const windows = [usage.window, usage.weekly];
    if (!windows.every(window => Number.isSafeInteger(window?.resetsAtMs)
        && window.resetsAtMs > now && Number.isInteger(window?.usedPercent)
        && window.usedPercent >= 0 && window.usedPercent < 100)) return null;
    return { availableUntilMs: Math.min(...windows.map(window => window.resetsAtMs)) };
  } finally {
    await host.close();
  }
}

function subscriptionLimit(terminal) {
  if (terminal.terminal !== 'failed') return null;
  const error = terminal.error;
  const quota = error?.quota;
  if (quota && typeof quota === 'object' && !Array.isArray(quota)) {
    const resetsAt = Number.isSafeInteger(quota.resetsAtMs) && quota.resetsAtMs > 0
      ? Math.ceil(quota.resetsAtMs / 1000) : undefined;
    return {
      ...(quota.limitKind === 'tierLimit' ? { window: 'provider_tier' } : {}),
      ...(resetsAt === undefined ? {} : { resets_at: resetsAt }),
    };
  }
  // Installed MSP v1 releases can carry a settled quota error as a provider
  // message. Only classify the exact provider diagnostic on the matched
  // terminal event. A generic 429 or a model message is not quota evidence.
  const message = error?.message;
  if (error?.kind !== 'modelError' || typeof message !== 'string' || message.length > 2048
      || !/^API error 429\b/.test(message) || !message.includes('Subscription quota exhausted')) {
    return null;
  }
  const reset = /Your usage window resets at (\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z)\b/.exec(message)?.[1];
  const millis = reset ? Date.parse(reset) : NaN;
  return {
    window: 'provider_tier',
    ...(Number.isFinite(millis) && new Date(millis).toISOString() === reset.replace('Z', '.000Z')
      ? { resets_at: Math.ceil(millis / 1000) } : {}),
  };
}

/** Execute a discrete MSP turn only after the caller journals the command and native session. */
export async function runMuseTurn({
  binary, cwd, env, provider = 'meta', model, nativeSessionId, commandId, text, beforeSubmit, signal,
  timeoutMs = 90_000, unrestricted = provider === 'meta', systemPromptAppend,
}) {
  if (!COMMAND.test(commandId ?? '') || (nativeSessionId !== undefined && !UUID.test(nativeSessionId))
    || (systemPromptAppend !== undefined && !validSystemPromptAppend(systemPromptAppend))
    || typeof text !== 'string' || !text.trim() || Buffer.byteLength(text) > MAX_TEXT
    || !['meta', 'echo'].includes(provider)) {
    throw new TypeError('Invalid selected Muse original');
  }
  const limit = AbortSignal.timeout(timeoutMs);
  const stop = signal ? AbortSignal.any([signal, limit]) : limit;
  let host;
  let selected;
  let exposed = false;
  let reason = 'muse_host_unavailable';
  try {
    stop.throwIfAborted();
    host = openHost({ binary, cwd, env, provider, model, unrestricted, stop, systemPromptAppend });
    const { request, receive } = host;
    const hello = await host.initialize();
    if (provider === 'meta') {
      // Usage is optional telemetry. Verify the effective credential on the
      // same host that would execute the turn, with the Contributor model
      // already selected. Stored and environment API keys are a billing lane
      // the owner did not select.
      reason = 'muse_subscription_unconfirmed';
      if (hello.experimentalApi !== true) return { phase: 'not_submitted', reason };
      const account = await request('account/read', {});
      if (account?.state !== 'accountLogin' || account.credentialRequired !== true) {
        return { phase: 'not_submitted', reason: 'muse_subscription_credential_required' };
      }
    }
    reason = 'muse_native_session_unconfirmed';
    const parameters = { commandId: museCommandId(), recoveryMode: 'off' };
    const opened = nativeSessionId
      ? await request('session/resume', { ...parameters, sessionId: nativeSessionId, excludeItems: true })
      : await request('session/start', { ...parameters, workspaceRoot: cwd,
        approvalMode: unrestricted ? 'allowAll' : 'denyUnmatched' });
    if (!UUID.test(opened.session?.sessionId ?? '') || opened.session.workspaceRoot !== cwd
        || opened.session.status !== 'idle' || (nativeSessionId && opened.session.sessionId !== nativeSessionId)) {
      throw new Error('MSP session does not match the selected idle workspace');
    }
    selected = opened.session.sessionId;
    if (unrestricted && opened.session.approvalMode?.mode !== 'allowAll') {
      reason = 'muse_native_approval_unconfirmed';
      const changeId = museCommandId();
      const approval = await request('session/setApprovalMode', {
        sessionId: selected, commandId: changeId, mode: 'allowAll',
      });
      if (approval.commandId !== changeId || approval.status !== 'accepted'
          || approval.effectiveMode?.mode !== 'allowAll') {
        return { phase: 'not_submitted', reason };
      }
    }
    reason = 'gateway_submission_not_recorded';
    if (await beforeSubmit({ sessionId: selected, commandId }) !== true) {
      return { phase: 'not_submitted', reason };
    }

    exposed = true;
    reason = 'muse_native_result_unconfirmed';
    let finalItem;
    let terminal;
    let nativeTurn;
    function event(packet) {
      const data = packet.params;
      if (data?.sessionId !== selected) return;
      if (packet.method === 'item/completed' && data.item?.kind === 'agentMessage'
          && data.item.messagePhase === 'finalAnswer') finalItem = data.item;
      if (packet.method === 'turn/completed') terminal = data;
    }
    const accepted = await request('turn/start', {
      commandId, sessionId: selected, input: [{ type: 'text', text }],
    }, event);
    nativeTurn = accepted.turnId;
    if (accepted.commandId !== commandId || typeof nativeTurn !== 'string'
        || !accepted.startedNewTurn || accepted.status !== 'accepted' || accepted.disposition !== 'started') {
      throw new Error('MSP original was not confirmed on an independent native turn');
    }
    while (terminal?.turnId !== nativeTurn) event(await receive());
    let identity = {};
    if (systemPromptAppend !== undefined) {
      // Report completion only when Muse's own durable record shows this run
      // started with the exact standing identity at the system rank.
      reason = 'muse_identity_readback_unconfirmed';
      const loaded = await readSystemPromptAppend(opened.session.path, nativeTurn).catch(() => undefined);
      // Muse records the settings text without its surrounding whitespace;
      // the standing identity file ends with a newline.
      if (loaded === undefined || (loaded !== systemPromptAppend && loaded !== systemPromptAppend.trim())) {
        return { phase: 'uncertain', reason, sessionId: selected, commandId, nativeTurn };
      }
      identity = { standingIdentitySha256: createHash('sha256').update(systemPromptAppend).digest('hex') };
      reason = 'muse_native_result_unconfirmed';
    }
    const quota = subscriptionLimit(terminal);
    if (quota) {
      return {
        phase: 'subscription_limited', sessionId: selected, commandId, nativeTurn,
        terminalObserved: true, ...identity,
        ...(finalItem?.turnId === nativeTurn ? { workObserved: true } : {}),
        limit: quota,
      };
    }
    if (terminal.terminal !== 'completed' || finalItem?.turnId !== nativeTurn
        || typeof finalItem.text !== 'string' || !finalItem.text.trim()
        || Buffer.byteLength(finalItem.text) > MAX_TEXT) {
      return { phase: 'uncertain', reason, sessionId: selected, commandId, nativeTurn };
    }
    return { phase: 'completed', sessionId: selected, commandId, nativeTurn, text: finalItem.text, ...identity };
  } catch {
    return exposed ? { phase: 'uncertain', reason, sessionId: selected, commandId }
      : { phase: 'not_submitted', reason };
  } finally {
    await host?.close();
  }
}
