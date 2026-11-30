import { spawn } from 'node:child_process';
import { acpFrames } from './frames.mjs';
import { nativeCorrections } from './native-corrections.mjs';
import { loadAcpSession, runAcpTurn, validateSessionId } from './turn.mjs';

/** Request account quota without opening a native session or prompt. */
export async function observeMiniMaxCapacity({ binary, cwd, env, signal = AbortSignal.timeout(8_000) }) {
  if (signal.aborted) return null;
  const child = spawn(binary, ['acp'], {
    cwd, env, stdio: ['pipe', 'pipe', 'ignore'], signal, killSignal: 'SIGKILL',
  });
  child.on('error', () => {});
  child.stdin.on('error', () => {});
  const closed = new Promise(resolve => child.once('close', resolve));
  const replies = acpFrames(child.stdout);
  async function request(id, method, params) {
    signal.throwIfAborted();
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    const { value } = await replies.next();
    signal.throwIfAborted();
    if (value?.id !== id || !('result' in value) || 'error' in value) {
      throw new Error('MiniMax account response unavailable');
    }
    return value.result;
  }
  try {
    const initialized = await request(1, 'initialize', { protocolVersion: 1, clientCapabilities: {} });
    if (initialized?.protocolVersion !== 1 || initialized.agentInfo?.name !== 'minimax-code'
        || initialized.agentInfo.version !== '0.8.0') return null;
    const snapshot = await request(2, 'mcode/account/quota/read', {});
    return miniMaxQuotaCapacity(snapshot, Date.now());
  } catch {
    return null;
  } finally {
    child.stdin.end();
    child.stdout.destroy();
    child.kill('SIGKILL');
    await closed;
  }
}

function miniMaxQuotaCapacity(snapshot, now) {
  if (snapshot?.schema !== 'mcode.token-plan-quota/v1') return null;
  const windows = [snapshot.fiveHour, snapshot.weekly];
  if (!windows.every(window => window && typeof window.unlimited === 'boolean'
      && (window.unlimited || (typeof window.remainingPercent === 'number'
        && Number.isFinite(window.remainingPercent)
        && window.remainingPercent >= 0 && window.remainingPercent <= 100))
      && (window.resetAtMs === undefined
        || (Number.isSafeInteger(window.resetAtMs) && window.resetAtMs > now)))) return null;
  const exhausted = windows.filter(window => !window.unlimited && window.remainingPercent === 0);
  if (exhausted.length) {
    if (exhausted.some(window => window.resetAtMs === undefined)) return null;
    return { exhaustedUntilMs: Math.max(...exhausted.map(window => window.resetAtMs)) };
  }
  return { availableUntilMs: Math.min(now + 60_000, ...windows.map(window => window.resetAtMs ?? Infinity)) };
}

/** Run one MiniMax Code turn without replacing an existing topic session. */
export async function runMiniMaxTurn({
  binary, cwd, env, mcpServers, nativeSessionId, text, guidanceFile, beforeSubmit, signal,
  interruptSignal, onInputAccepted, onToolUpdate, allowLongTurn, takeCorrections, listenForCorrections,
}) {
  const args = ['acp'];
  if (guidanceFile) args.push('--append-system-prompt-file', guidanceFile);
  const corrections = listenForCorrections ? nativeCorrections() : undefined;
  const steering = corrections ? {
    startPromptRequests(sessionId, submit) {
      return listenForCorrections(() => {
        for (const correction of takeCorrections(corrections.remaining)) {
          const { id } = correction;
          const original = corrections.register(correction);
          submit('mcode/session/steer', { sessionId, text: original, clientRequestId: id },
            () => corrections.markSubmitted(id), ({ error }) => {
              // The pinned extension rejects this before queueing or steering.
              // All other errors and lost responses need history evidence.
              if (error?.code === -32602 && error.message
                  === 'Invalid params: Steering requires an admitted, active ACP prompt Turn for this Session.') {
                corrections.markRefused(id);
              }
            });
        }
      });
    },
    afterPrompt(request, initialized, sessionId) {
      return corrections.readback(request, initialized, { cwd, mcpServers, sessionId });
    },
  } : {};
  const result = await runAcpTurn({
    binary, args, cwd, env, text, beforeSubmit, signal, interruptSignal, onInputAccepted, onToolUpdate, allowLongTurn,
    unavailable: 'minimax_unavailable', openFailure: 'minimax_session_unconfirmed',
    allowLargeCommandList: true, preserveMessageBoundaries: true,
    ...steering,
    async openSession(request, initialized) {
      const { name, version } = initialized.agentInfo ?? {};
      if (name !== 'minimax-code' || version !== '0.8.0') {
        throw new Error('Qualified MiniMax Code ACP required');
      }
      if (nativeSessionId !== undefined) {
        await loadAcpSession(request, initialized, { cwd, mcpServers, sessionId: nativeSessionId });
        return nativeSessionId;
      }
      const started = await request('session/new', { cwd, mcpServers });
      return validateSessionId(started?.sessionId);
    },
  });
  return corrections ? corrections.outcome(result) : result;
}
