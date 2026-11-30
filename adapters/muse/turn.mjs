import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { addAbortListener } from 'node:events';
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

function openHost({ binary, cwd, env, provider, model, unrestricted, stop }) {
  const args = ['serve', '--provider', provider, '--disable-request-user-input'];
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
        && window.usedPercent >= 0 && window.usedPercent <= 100)) return null;
    const exhausted = windows.filter(window => window.usedPercent === 100);
    if (exhausted.length) {
      return { exhaustedUntilMs: Math.max(...exhausted.map(window => window.resetsAtMs)) };
    }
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

function confirmsOriginalOnly(snapshot, selected, nativeTurn, commandId, quota) {
  const { session, lastTurn, history } = snapshot ?? {};
  if (session?.sessionId !== selected || session.status !== 'idle' || session.activeTurnId !== null
      || lastTurn?.turnId !== nativeTurn || lastTurn.error?.retryable !== true
      || history?.mode !== 'inline' || history.checkpointBoundary || !Array.isArray(history.items)) {
    return false;
  }
  const retainedQuota = subscriptionLimit(lastTurn);
  if (!retainedQuota || retainedQuota.window !== quota.window || retainedQuota.resets_at !== quota.resets_at) {
    return false;
  }
  const items = history.items.filter(item => item?.turnId === nativeTurn);
  return items.length === 1 && items[0].kind === 'userMessage' && items[0].commandId === commandId;
}

/** Execute a discrete MSP turn only after the caller journals the command and native session. */
export async function runMuseTurn({
  binary, cwd, env, provider = 'meta', model, nativeSessionId, commandId, text, beforeSubmit, signal,
  timeoutMs = 90_000, unrestricted = provider === 'meta',
}) {
  if (!COMMAND.test(commandId ?? '') || (nativeSessionId !== undefined && !UUID.test(nativeSessionId))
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
    host = openHost({ binary, cwd, env, provider, model, unrestricted, stop });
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
    const workTurns = new Set();
    const streamedItems = new Map();
    function observeWork(method, data) {
      const { item } = data;
      if (method === 'item/delta') {
        const turn = streamedItems.get(data.itemId);
        if (turn && typeof data.delta === 'string' && data.delta.length) workTurns.add(turn);
        return;
      }
      if (!['item/started', 'item/updated', 'item/completed'].includes(method)
          || typeof item?.turnId !== 'string'
          || (nativeTurn ? item.turnId !== nativeTurn : workTurns.size >= 16)) return;
      if (['toolCall', 'subagent', 'hookRun', 'userShell', 'webSearch', 'workflow'].includes(item.kind)) {
        workTurns.add(item.turnId);
      }
      if (item.kind !== 'agentMessage' && item.kind !== 'reasoning') return;
      if (typeof item.text === 'string' && item.text.trim()) workTurns.add(item.turnId);
      if (typeof item.itemId === 'string' && streamedItems.size < 64) {
        streamedItems.set(item.itemId, item.turnId);
      }
    }
    function event(packet) {
      const data = packet.params;
      if (data?.sessionId !== selected) return;
      const { item } = data;
      observeWork(packet.method, data);
      if (packet.method === 'item/completed' && item?.kind === 'agentMessage'
          && item.messagePhase === 'finalAnswer') finalItem = item;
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
    const quota = subscriptionLimit(terminal);
    if (quota) {
      const workObserved = workTurns.has(nativeTurn)
        || (Number.isSafeInteger(terminal.timeToFirstTokenMs) && terminal.timeToFirstTokenMs >= 0)
        || [terminal.usage?.outputTokens, terminal.usage?.reasoningTokens]
          .some(tokens => Number.isSafeInteger(tokens) && tokens > 0);
      let readback = workObserved ? true : undefined;
      if (!workObserved && terminal.error?.retryable === true && quota.resets_at !== undefined) {
        // The error settles the provider refusal. The exact durable session
        // fold distinguishes an initial refusal from work before the 429.
        const snapshot = await request('session/read', { sessionId: selected, excludeItems: false })
          .catch(() => null);
        if (confirmsOriginalOnly(snapshot, selected, nativeTurn, commandId, quota)) readback = false;
      }
      return {
        phase: 'subscription_limited', sessionId: selected, commandId, nativeTurn,
        terminalObserved: true,
        ...(readback === undefined ? {} : { workObserved: readback }),
        limit: quota,
      };
    }
    if (terminal.terminal !== 'completed' || finalItem?.turnId !== nativeTurn
        || typeof finalItem.text !== 'string' || !finalItem.text.trim()
        || Buffer.byteLength(finalItem.text) > MAX_TEXT) {
      return { phase: 'uncertain', reason, sessionId: selected, commandId, nativeTurn };
    }
    return { phase: 'completed', sessionId: selected, commandId, nativeTurn, text: finalItem.text };
  } catch {
    return exposed ? { phase: 'uncertain', reason, sessionId: selected, commandId }
      : { phase: 'not_submitted', reason };
  } finally {
    await host?.close();
  }
}
