const MAX_FRAME = 512 * 1024;
const MAX_COMMANDS_FRAME = 768 * 1024;
// An oversized tool call notification is scanned, never retained, up to this.
const MAX_OMITTED_FRAME = 32 * 1024 * 1024;
const HEAD_BYTES = 4096;
// The exact head of an Antigravity tool call notification: no request ID can
// precede params, and the scanner requires the object to close right after it.
const TOOL_CALL_HEAD = /^\{"jsonrpc":"2\.0","method":"session\/update","params":\{"sessionId":"([^"\\]{1,256})","update":\{"sessionUpdate":"(tool_call|tool_call_update)","toolCallId":"([^"\\]{1,128})"/;

function isCommandList(message) {
  const update = message.params?.update;
  return message.method === 'session/update' && !('id' in message)
    && update?.sessionUpdate === 'available_commands_update'
    && Array.isArray(update.availableCommands);
}

function isToolCall(message) {
  const update = message.params?.update;
  return message.method === 'session/update' && !('id' in message)
    && typeof message.params?.sessionId === 'string'
    && (update?.sessionUpdate === 'tool_call' || update?.sessionUpdate === 'tool_call_update')
    && typeof update.toolCallId === 'string';
}

// The same notification without its oversized content (file text, diffs).
function omitted(sessionId, sessionUpdate, toolCallId, bytes) {
  return { jsonrpc: '2.0', method: 'session/update', params: { sessionId,
    update: { sessionUpdate, toolCallId, _meta: { gateway: { omittedBytes: bytes } } } } };
}

// Track the JSON structure of a frame that is not retained: string-aware
// depth, and that the top-level object ends immediately after params closes.
function structureScanner() {
  let depth = 0;
  let inString = false;
  let escaped = false;
  let afterParams = false;
  let closed = false;
  let valid = true;
  return {
    feed(bytes) {
      for (let i = 0; valid && i < bytes.length; i += 1) {
        const b = bytes[i];
        if (inString) {
          if (escaped) escaped = false;
          else if (b === 92) escaped = true;
          else if (b === 34) inString = false;
          continue;
        }
        if (b === 32 || b === 9 || b === 13) continue;
        if (closed || (afterParams && b !== 125)) {
          valid = false;
        } else if (b === 34) {
          inString = true;
        } else if (b === 123 || b === 91) {
          depth += 1;
        } else if (b === 125 || b === 93) {
          depth -= 1;
          if (depth < 0) valid = false;
          else if (depth === 0) closed = true;
          else if (depth === 1) afterParams = true;
        }
      }
    },
    get complete() { return valid && closed && !inString; },
  };
}

// Qwen Code advertises its installed command and skill catalog in a single
// notification. Keep the larger envelope specific to that notification.
// With compactOversizedToolCalls, an oversized tool call notification (for
// example a replayed file edit while loading a history) is passed on without
// its content instead of ending the conversation; anything else still fails.
export async function* acpFrames(stream, { allowLargeCommandList = false, compactOversizedToolCalls = false } = {}) {
  const decoder = new TextDecoder('utf8', { fatal: true });
  const maximum = allowLargeCommandList ? MAX_COMMANDS_FRAME : MAX_FRAME;
  let pending = Buffer.alloc(0);
  let skipping;
  for await (const bytes of stream) {
    let start = 0;
    while (start < bytes.length) {
      const end = bytes.indexOf(10, start);
      const part = bytes.subarray(start, end < 0 ? bytes.length : end);
      if (!skipping && pending.length + part.length > maximum) {
        if (!compactOversizedToolCalls) throw new Error('ACP frame exceeds bound');
        const head = Buffer.concat([pending, part.subarray(0, HEAD_BYTES)]).subarray(0, HEAD_BYTES);
        skipping = { head: Buffer.from(head), bytes: pending.length, scanner: structureScanner() };
        skipping.scanner.feed(pending);
        pending = Buffer.alloc(0);
      }
      if (skipping) {
        skipping.bytes += part.length;
        if (skipping.bytes > MAX_OMITTED_FRAME) throw new Error('ACP frame exceeds bound');
        skipping.scanner.feed(part);
        if (end < 0) break;
        const match = TOOL_CALL_HEAD.exec(skipping.head.toString('latin1'));
        if (!match || !skipping.scanner.complete) throw new Error('ACP frame exceeds bound');
        const message = omitted(match[1], match[2], match[3], skipping.bytes);
        skipping = undefined;
        start = end + 1;
        yield message;
        continue;
      }
      pending = Buffer.concat([pending, part]);
      if (end < 0) break;
      let message = JSON.parse(decoder.decode(pending));
      if (message?.jsonrpc !== '2.0') throw new Error('Invalid ACP message');
      if (pending.length > MAX_FRAME && !isCommandList(message)) {
        if (!compactOversizedToolCalls || !isToolCall(message)) throw new Error('ACP frame exceeds bound');
        const { sessionId, update } = message.params;
        message = omitted(sessionId, update.sessionUpdate, update.toolCallId, pending.length);
      }
      pending = Buffer.alloc(0);
      start = end + 1;
      yield message;
    }
  }
  if (skipping || pending.length) throw new Error('Unterminated ACP frame');
}
