import { execFile, spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { addAbortListener } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';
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
const exec = promisify(execFile);
const CONTROLLER = 'mcp__matrix__interaction_controller';
const TRACKED_CALLS = 16;

function toolArguments(raw) {
  if (typeof raw !== 'string' || Buffer.byteLength(raw) > MAX_TEXT) return undefined;
  try { return JSON.parse(raw); }
  catch { return undefined; }
}

/** Execute a discrete MSP turn only after the caller journals the command and native session. */
export async function runMuseTurn({
  binary, cwd, env, provider = 'meta', model, nativeSessionId, commandId, text, beforeSubmit, onInputAccepted, signal, interruptSignal,
  trustWorkspace = false, controller, timeoutMs = 90_000,
}) {
  if (!COMMAND.test(commandId ?? '') || (nativeSessionId !== undefined && !UUID.test(nativeSessionId))
    || typeof text !== 'string' || !text.trim() || Buffer.byteLength(text) > MAX_TEXT
    || !['meta', 'echo'].includes(provider)) {
    throw new TypeError('Invalid selected Muse original');
  }
  const limit = AbortSignal.timeout(timeoutMs);
  const stop = signal ? AbortSignal.any([signal, limit]) : limit;
  let child;
  let closed;
  let cancellation;
  let interruptListener;
  let interruptDeadline;
  let selected;
  let exposed = false;
  let reason = 'muse_host_unavailable';
  try {
    stop.throwIfAborted();
    if (provider === 'meta') {
      reason = 'muse_subscription_unconfirmed';
      const { stdout } = await exec(binary, ['usage', '--json'], {
        cwd, env, signal: stop, timeout: 10_000, maxBuffer: 16 * 1024,
      });
      const usage = JSON.parse(stdout);
      if (usage?.schemaVersion !== 1 || typeof usage.allowance?.tier !== 'string'
        || !usage.allowance.tier.trim()) {
        if (usage?.schemaVersion === 1 && usage.reason === 'api_key') {
          reason = 'muse_subscription_credential_required';
        }
        return { phase: 'not_submitted', reason };
      }
      reason = 'muse_host_unavailable';
    }
    const args = ['serve', '--provider', provider, '--disable-request-user-input'];
    if (trustWorkspace) args.push('--trust-workspace');
    if (provider === 'meta') args.push('--model', model, '--contributor-mode', 'on');
    else args.push('--disable-write', '--disable-shell');
    child = spawn(binary, args, { cwd, env, stdio: ['pipe', 'pipe', 'ignore'] });
    child.on('error', () => {});
    child.stdin.on('error', () => {});
    closed = new Promise(resolve => child.once('close', resolve));
    cancellation = addAbortListener(stop, () => child.kill('SIGTERM'));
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
    const hello = await request('initialize', {
      clientInfo: { name: 'daimon_gateway', version: '1' },
      ...(controller ? { capabilities: { requestedCapabilities: ['sessionMcp'], experimentalApi: true } } : {}),
    });
    if (hello.schema?.version !== 1 || hello.sessionDurability !== 'durable') {
      throw new Error('MSP v1 durable session host required');
    }
    if (controller && !hello.grantedCapabilities?.includes('sessionMcp')) {
      throw new Error('MSP session MCP support required');
    }
    await send({ method: 'initialized' });
    reason = 'muse_native_session_unconfirmed';
    const parameters = { commandId: museCommandId(), recoveryMode: 'off',
      ...(controller ? { approvalMode: 'onRequest', config: { mcpServers: { matrix: controller.server } } } : {}),
    };
    const opened = nativeSessionId
      ? await request('session/resume', { ...parameters, sessionId: nativeSessionId, excludeItems: true })
      : await request('session/start', { approvalMode: 'denyUnmatched', ...parameters, workspaceRoot: cwd });
    if (!UUID.test(opened.session?.sessionId ?? '') || opened.session.workspaceRoot !== cwd
        || opened.session.status !== 'idle' || (nativeSessionId && opened.session.sessionId !== nativeSessionId)) {
      throw new Error('MSP session does not match the selected idle workspace');
    }
    selected = opened.session.sessionId;
    if (controller) {
      reason = 'muse_controller_unavailable';
      const deadline = Date.now() + 5_000;
      for (;;) {
        const { servers } = await request('mcpServer/readInventory', { sessionId: selected });
        const server = servers?.find(server => server.name === 'matrix');
        if (server?.state === 'connected') break;
        if (server?.state !== 'starting' || Date.now() >= deadline) {
          throw new Error('MSP controller server is unavailable');
        }
        await delay(50, undefined, { signal: stop });
      }
    }
    reason = 'gateway_submission_not_recorded';
    if (await beforeSubmit({ sessionId: selected, commandId }) !== true) {
      return { phase: 'not_submitted', reason };
    }

    if (interruptSignal?.aborted) {
      return { phase: 'not_submitted', reason: 'native_interrupt_before_prompt' };
    }
    exposed = true;
    reason = 'muse_native_result_unconfirmed';
    let finalItem;
    let terminal;
    let nativeTurn;
    let userTurn;
    let reported = false;
    const decisions = new Set();
    const approvedCalls = new Map();
    async function reportInput() {
      if (reported || !nativeTurn || userTurn !== nativeTurn || !onInputAccepted) return;
      reported = true;
      await onInputAccepted(selected);
    }
    function event(packet) {
      const data = packet.params;
      if (data?.sessionId !== selected) return;
      if (packet.method === 'item/completed') {
        const item = data.item;
        if (item?.kind === 'userMessage' && item.commandId === commandId && item.text === text
            && typeof item.turnId === 'string' && (!nativeTurn || item.turnId === nativeTurn)) {
          userTurn = item.turnId;
        } else if (item?.kind === 'agentMessage' && item.messagePhase === 'finalAnswer') {
          finalItem = item;
        }
      }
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
    let submittedInterrupt;
    if (interruptSignal && UUID.test(nativeTurn)) {
      interruptListener = addAbortListener(interruptSignal, () => {
        if (terminal?.turnId === nativeTurn || stop.aborted) return;
        submittedInterrupt = send({
          id: ++nextId, method: 'turn/interrupt',
          params: { commandId: museCommandId(), sessionId: selected, turnId: nativeTurn },
        }).then(() => true, () => false);
        interruptDeadline = setTimeout(() => child.kill('SIGTERM'), 5_000);
      });
    }
    await reportInput();
    while (terminal?.turnId !== nativeTurn) {
      const packet = await receive();
      const data = packet.params;
      const item = data?.item;
      if (controller && !packet.method && decisions.delete(packet.id) && !packet.result) {
        throw new Error('MSP approval outcome unconfirmed');
      }
      if (controller && data?.sessionId === selected) {
        if (packet.method === 'approval/requested' && data.turnId === nativeTurn
            && data.currentRequirementId?.approvalId === data.approvalId
            && typeof data.approvalId === 'string') {
          if (decisions.size >= TRACKED_CALLS) throw new Error('Too many pending MSP approvals');
          const { toolCallId, toolName, rawArgs, availableChoices } = data;
          const key = reported && !interruptSignal?.aborted && toolName === CONTROLLER
            && typeof toolCallId === 'string' && approvedCalls.size < TRACKED_CALLS
            && !approvedCalls.has(toolCallId) && controller.key(toolArguments(rawArgs));
          const choiceId = key ? 'allow_once' : 'abort';
          if (!availableChoices?.some(choice => choice.choiceId === choiceId)) {
            throw new Error('MSP approval choice unavailable');
          }
          if (key) approvedCalls.set(toolCallId, key);
          const id = ++nextId;
          decisions.add(id);
          await send({ id, method: 'approval/decide', params: { commandId: museCommandId(),
            sessionId: selected, approvalId: data.approvalId,
            requirementId: data.currentRequirementId, choiceId,
          } });
        } else if (packet.method === 'item/started' && item?.turnId === nativeTurn
            && item.kind === 'toolCall' && item.status === 'inProgress' && item.tool === CONTROLLER
            && !interruptSignal?.aborted) {
          const key = controller.key(toolArguments(item.args));
          if (key && approvedCalls.get(item.callId) === key) {
            approvedCalls.set(item.callId, false);
            controller.started(key);
          }
        }
      }
      event(packet);
      await reportInput();
    }
    if (terminal.terminal === 'cancelled' && await submittedInterrupt === true) {
      return { phase: 'interrupted', sessionId: selected, commandId, nativeTurn };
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
    cancellation?.[Symbol.dispose]();
    interruptListener?.[Symbol.dispose]();
    clearTimeout(interruptDeadline);
    if (child) {
      child.stdin.end();
      child.stdout.destroy();
      const cleanup = setTimeout(() => child.kill('SIGKILL'), 750);
      try { await closed; }
      finally { clearTimeout(cleanup); }
    }
  }
}
