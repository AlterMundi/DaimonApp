import { spawn } from 'node:child_process';
import { addAbortListener, once } from 'node:events';

import { acpFrames } from './frames.mjs';

const MAX_INPUT_BYTES = 16 * 1024;
const MAX_REPLY_BYTES = 64 * 1024;
const DEADLINE_MS = 120_000;
// Session metadata an agent may announce at any time; it is not native work.
const QUIET_UPDATES = new Set(['available_commands_update', 'current_mode_update']);
// The session/prompt error of a refused prompt, carried beside an outcome (a
// symbol key, never serialized): { error, beforeWork }. beforeWork means the
// prompt carried no native activity, acceptance or interrupt at all.
export const PROMPT_REFUSAL = Symbol('acp.promptRefusal');

export function validateSessionId(value) {
  if (typeof value !== 'string' || value.length === 0 || Buffer.byteLength(value) > 256
      || /[\s\p{Cc}]/u.test(value)) throw new Error('Invalid native ACP session ID');
  return value;
}

export async function loadAcpSession(request, initialized, { cwd, mcpServers, sessionId, onUpdate }) {
  validateSessionId(sessionId);
  if (initialized.agentCapabilities?.loadSession !== true) {
    throw new Error('ACP session load unavailable');
  }
  const loaded = await request('session/load', { cwd, mcpServers, sessionId }, update => {
    if (update?.sessionId !== sessionId) throw new Error('ACP history came from another session');
    return onUpdate?.(update.update);
  });
  if (!loaded || typeof loaded !== 'object' || Array.isArray(loaded)
      || ('sessionId' in loaded && loaded.sessionId !== sessionId)) {
    throw new Error('ACP session load did not confirm the selected session');
  }
  return loaded;
}

export async function runAcpTurn({
  binary, args, cwd, env, text, beforeSubmit, signal, openSession,
  unavailable, openFailure, allowLargeCommandList = false, compactOversizedToolCalls = false, selectPermission, instructions, images = [],
  onInputAccepted, onToolUpdate, interruptSignal, allowLongTurn, onPromptRequest, afterPrompt,
  startPromptRequests, preserveMessageBoundaries = false, promptQuota, quotaBeforeWork = false,
}) {
  if (typeof text !== 'string' || (!text.trim() && !images.length) || Buffer.byteLength(text) > MAX_INPUT_BYTES) {
    throw new TypeError('Invalid ACP foreground input');
  }
  if (instructions !== undefined && (typeof instructions !== 'string'
      || !instructions.trim() || Buffer.byteLength(instructions) > 16 * 1024)) {
    throw new TypeError('Invalid ACP receiving guidance');
  }
  const timeout = new AbortController();
  const deadline = setTimeout(() => timeout.abort(), DEADLINE_MS);
  const stop = signal ? AbortSignal.any([signal, timeout.signal]) : timeout.signal;
  let child;
  let closed;
  let cancellation;
  let cancellationDeadline;
  let interruptListener;
  let unsubscribePromptRequests;
  let promptOpen = false;
  let interruptSent = false;
  let nativeSessionId;
  let exposed = false;
  let inputAccepted = false;
  let rejectedTool = false;
  let workObserved = false;
  // Any native activity while the prompt is open: an update other than
  // command or mode metadata, a client request, or a sideband submission.
  let promptActivity = false;
  let subscriptionLimit;
  let promptError;
  async function acceptInput() {
    if (!interruptSent && !inputAccepted && onInputAccepted) {
      await onInputAccepted(nativeSessionId);
      inputAccepted = true;
    }
  }
  let reason = unavailable;
  try {
    stop.throwIfAborted();
    child = spawn(binary, args, {
      cwd, env,
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    child.on('error', () => {});
    child.stdin.on('error', () => {});
    closed = new Promise(resolve => child.once('close', resolve));
    cancellation = addAbortListener(stop, () => {
      if (!exposed) {
        child.kill('SIGKILL');
        return;
      }
      if (!interruptSent) sendCancellation();
      clearTimeout(cancellationDeadline);
      cancellationDeadline = setTimeout(() => child.kill('SIGKILL'), 500);
    });
    function sendCancellation() {
      child.stdin.write(JSON.stringify({
        jsonrpc: '2.0', method: 'session/cancel', params: { sessionId: nativeSessionId },
      }) + '\n');
    }
    function requestInterrupt() {
      if (stop.aborted) return;
      interruptSent = true;
      sendCancellation();
      // Leave time for the worker to close and return its receipt to Gateway.
      cancellationDeadline = setTimeout(() => child.kill('SIGKILL'), 2_500);
    }
    const replies = acpFrames(child.stdout, { allowLargeCommandList, compactOversizedToolCalls });
    let nextId = 0;
    const promptRequests = new Map();
    async function send(message, onWritten) {
      stop.throwIfAborted();
      const writable = child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
      onWritten?.();
      if (!writable) {
        await once(child.stdin, 'drain', { signal: stop });
      }
    }
    function submitDuringPrompt(method, params, onWritten, onReply) {
      if (!promptOpen || interruptSent || stop.aborted) return;
      promptActivity = true;
      const id = ++nextId;
      promptRequests.set(id, onReply);
      // The main reader dispatches sideband replies. A write failure cannot
      // prove whether the adapter received the operation.
      void send({ id, method, params }, onWritten).catch(() => child.stdin.destroy());
    }
    async function request(method, params, onUpdate, onWritten) {
      const id = ++nextId;
      await send({ id, method, params }, onWritten);
      for (;;) {
        stop.throwIfAborted();
        const { value, done } = await replies.next();
        stop.throwIfAborted();
        if (done) throw new Error('ACP closed before its response');
        if (typeof value.method === 'string') {
          if (method === 'session/prompt' && ('id' in value || !QUIET_UPDATES.has(value.params?.update?.sessionUpdate))) {
            promptActivity = true;
          }
          if ('id' in value) {
            if (value.method === 'session/request_permission' && (selectPermission || interruptSent)) {
              const activePrompt = exposed && !interruptSent && value.params?.sessionId === nativeSessionId;
              const optionId = activePrompt ? await selectPermission(value.params) : undefined;
              if (activePrompt && optionId && !interruptSent) {
                await acceptInput();
                rejectedTool ||= Array.isArray(value.params.options) && value.params.options.some(
                  option => option?.optionId === optionId && option.kind === 'reject_once');
              }
              await send({ id: value.id, result: { outcome: optionId && !interruptSent
                ? { outcome: 'selected', optionId } : { outcome: 'cancelled' } } });
            } else {
              const result = method === 'session/prompt' && value.params?.sessionId === nativeSessionId
                ? await onPromptRequest?.(value.method, value.params, interruptSent) : undefined;
              await send(result === undefined
                ? { id: value.id, error: { code: -32601, message: 'Client operation unavailable' } }
                : { id: value.id, result });
            }
          } else if (value.method === 'session/update') {
            await onUpdate?.(value.params);
          }
          continue;
        }
        if (promptRequests.has(value.id)) {
          const onReply = promptRequests.get(value.id);
          promptRequests.delete(value.id);
          onReply?.(value);
          continue;
        }
        if (value.id !== id || !('result' in value) || 'error' in value) {
          if (method === 'session/prompt' && value.id === id && !('result' in value)) {
            promptError = value.error ?? {};
            subscriptionLimit = promptQuota?.(value.error);
          }
          throw new Error('ACP response unconfirmed');
        }
        return value.result;
      }
    }

    const initialized = await request('initialize', { protocolVersion: 1, clientCapabilities: {} });
    if (initialized?.protocolVersion !== 1) throw new Error('ACP v1 required');
    reason = openFailure;
    if (images.length && initialized.agentCapabilities?.promptCapabilities?.image !== true) {
      return { phase: 'not_submitted', reason: 'acp_image_input_unavailable' };
    }
    nativeSessionId = validateSessionId(await openSession(request, initialized));

    reason = 'gateway_submission_not_recorded';
    stop.throwIfAborted();
    let abortDecision;
    const aborted = new Promise(resolve => {
      abortDecision = addAbortListener(stop, () => resolve(false));
    });
    try {
      if (await Promise.race([beforeSubmit(nativeSessionId), aborted]) !== true) {
        return { phase: 'not_submitted', reason };
      }
    } finally {
      abortDecision[Symbol.dispose]();
    }
    if (interruptSignal?.aborted) {
      return { phase: 'not_submitted', reason: 'native_interrupt_before_prompt' };
    }
    if (allowLongTurn?.() === true) clearTimeout(deadline);
    exposed = true;
    reason = 'native_result_unconfirmed';

    let answer = '';
    let answerBytes = 0;
    let messageId;
    const terminal = await request('session/prompt', {
      sessionId: nativeSessionId,
      prompt: [
        ...(instructions ? [{ type: 'text', text: instructions }] : []),
        ...(text ? [{ type: 'text', text }] : []),
        ...images,
      ],
    }, async ({ sessionId, update } = {}) => {
      if (sessionId !== nativeSessionId) throw new Error('ACP update came from another session');
      if (!interruptSent && (update?.sessionUpdate === 'tool_call' || update?.sessionUpdate === 'tool_call_update')) {
        workObserved = true;
        await onToolUpdate?.(update, acceptInput);
      }
      if (update?.sessionUpdate !== 'agent_message_chunk' || update.content?.type !== 'text') return;
      const chunk = update.content.text;
      if (typeof chunk !== 'string') throw new Error('Invalid response text');
      const nextId = typeof update.messageId === 'string' ? update.messageId : undefined;
      const separator = preserveMessageBoundaries && answer && messageId
        && nextId && nextId !== messageId ? '\n\n' : '';
      answerBytes += Buffer.byteLength(chunk) + separator.length;
      if (answerBytes > MAX_REPLY_BYTES) throw new Error('ACP response exceeds bound');
      if (chunk.trim()) {
        workObserved = true;
        await acceptInput();
      }
      answer += separator + chunk;
      messageId = nextId;
    }, () => {
      if (interruptSignal) interruptListener = addAbortListener(interruptSignal, requestInterrupt);
      promptOpen = true;
      unsubscribePromptRequests = startPromptRequests?.(nativeSessionId, submitDuringPrompt);
    });
    promptOpen = false;
    unsubscribePromptRequests?.();
    unsubscribePromptRequests = undefined;
    if (interruptSent && terminal?.stopReason === 'cancelled') {
      return { phase: 'interrupted', sessionId: nativeSessionId };
    }
    const visible = answer.trim();
    const rawToolCall = visible.startsWith('<tool_call>')
      && visible.includes('<function=')
      && !visible.replace(/<tool_call>[\s\S]*?<\/tool_call>/g, '').trim();
    if (terminal?.stopReason !== 'end_turn' || !visible || rawToolCall) {
      return { phase: 'uncertain',
        reason: rejectedTool && !interruptSent ? 'native_tool_declined_without_reply' : reason,
        sessionId: nativeSessionId };
    }
    let evidence;
    if (afterPrompt) {
      // A long prompt releases its startup deadline. Optional receipt reads
      // are finite even after the model has returned.
      const receiptDeadline = setTimeout(() => child.kill('SIGKILL'), 5_000);
      try {
        evidence = await afterPrompt(request, initialized, nativeSessionId);
      } catch {
        // Preserve the confirmed root final when supplemental history cannot
        // be read. The adapter still reports the inputs it exposed.
      } finally {
        clearTimeout(receiptDeadline);
      }
    }
    return { phase: 'completed', sessionId: nativeSessionId, text: answer, ...evidence };
  } catch {
    const refused = outcome => {
      if (promptError !== undefined) {
        Object.defineProperty(outcome, PROMPT_REFUSAL, { value: { error: promptError,
          beforeWork: !promptActivity && !workObserved && !inputAccepted && !interruptSent && !stop.aborted } });
      }
      return outcome;
    };
    if (subscriptionLimit && !interruptSent && !stop.aborted) {
      // A refusal of a prompt that carried no native activity at all is a
      // refusal before work, but only for an adapter that opted in.
      const before = quotaBeforeWork && !promptActivity && !workObserved && !inputAccepted;
      return refused({ phase: 'subscription_limited', sessionId: nativeSessionId, terminalObserved: true,
        ...(workObserved ? { workObserved } : {}),
        ...(before ? { workObserved: false, quotaResumeBound: true, steerSubmitted: [] } : {}),
        limit: subscriptionLimit });
    }
    return exposed
      ? refused({ phase: 'uncertain',
        reason: rejectedTool && !interruptSent && !stop.aborted ? 'native_tool_declined_without_reply' : reason,
        sessionId: nativeSessionId })
      : { phase: 'not_submitted', reason };
  } finally {
    promptOpen = false;
    unsubscribePromptRequests?.();
    clearTimeout(deadline);
    interruptListener?.[Symbol.dispose]();
    cancellation?.[Symbol.dispose]();
    clearTimeout(cancellationDeadline);
    if (child) {
      child.stdin.end();
      child.stdout.resume();
      const kill = setTimeout(() => {
        child.kill('SIGKILL');
        child.stdout.destroy();
        child.stdin.destroy();
      }, 750);
      try {
        await closed;
      } finally {
        clearTimeout(kill);
      }
    }
  }
}
