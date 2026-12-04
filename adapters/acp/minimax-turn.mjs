import { nativeCorrections } from './native-corrections.mjs';
import { loadAcpSession, runAcpTurn, validateSessionId } from './turn.mjs';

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
