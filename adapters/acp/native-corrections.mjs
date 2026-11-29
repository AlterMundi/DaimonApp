import { UUID } from '../worker-pipes.mjs';
import { loadAcpSession } from './turn.mjs';

// A native acknowledgment only establishes submission. An exact user
// message in the same session establishes incorporation.
export function nativeCorrections() {
  const originals = new Map();
  const submitted = new Set();
  return {
    get remaining() { return 8 - originals.size; },
    register({ id, text }) {
      if (originals.size >= 8 || !UUID.test(id) || originals.has(id) || typeof text !== 'string'
          || !text.trim() || Buffer.byteLength(text) > 16 * 1024) {
        throw new Error('Invalid retained ACP correction');
      }
      const original = `[Gateway correction ${id}]\n${text}`;
      originals.set(id, original);
      return original;
    },
    markSubmitted(id) { submitted.add(id); },
    markRefused(id) { submitted.delete(id); },
    async readback(request, initialized, options) {
      if (!submitted.size) return {};
      const included = new Set();
      await loadAcpSession(request, initialized, {
        ...options,
        onUpdate(update) {
          if (update?.sessionUpdate !== 'user_message_chunk' || update.content?.type !== 'text') return;
          for (const id of submitted) {
            if (update.content.text === originals.get(id)) included.add(id);
          }
        },
      });
      return { steerIncorporated: [...included] };
    },
    outcome(result) {
      return { steerIncorporated: [], ...result, steerSubmitted: [...submitted] };
    },
  };
}
