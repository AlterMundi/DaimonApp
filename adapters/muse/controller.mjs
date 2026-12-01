import { writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

import { callController, CONTROLLER, controllerBridge, controllerCallKey, controllerError } from '../acp/controller-bridge.mjs';
import { frames, privateBytes, writeFrame } from '../worker-pipes.mjs';

const SERVER = 'daimon_gateway';
const TOOL = `mcp__${SERVER}__${CONTROLLER}`;
const ACCESS = 'muse-controller.json';
const MAX_CALLS = 16;

export async function museController(correlation, output, stop) {
  const bridge = await controllerBridge(correlation, output, stop);
  const directory = dirname(bridge.access.path);
  try {
    await writeFile(join(directory, ACCESS), JSON.stringify(bridge.access), { mode: 0o600, flag: 'wx' });
  } catch (error) {
    await bridge.close();
    throw error;
  }

  const nativeCalls = new Map();
  return {
    directory,
    config: { mcpServers: { [SERVER]: {
      transport: 'stdio',
      command: process.execPath,
      args: [fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url)), '--controller-mcp'],
    } } },
    close: bridge.close,
    serve(input, nativeSessionId) {
      return bridge.serve(input, nativeSessionId, async key => {
        for (let attempts = 0; key && attempts < 50 && !stop.signal.aborted; attempts++) {
          for (const [callId, observed] of nativeCalls) {
            if (observed !== key) continue;
            nativeCalls.set(callId, null);
            return true;
          }
          await delay(10, undefined, { signal: stop.signal });
        }
        return false;
      });
    },
    valid(item) {
      return item?.kind === 'toolCall' && item.tool === TOOL && typeof item.callId === 'string'
        && typeof item.args === 'string' && Buffer.byteLength(item.args) <= 16 * 1024;
    },
    observe(item) {
      if (nativeCalls.size >= MAX_CALLS || nativeCalls.has(item.callId)) return;
      let args;
      try { args = JSON.parse(item.args); }
      catch { return; }
      const key = controllerCallKey(args);
      if (key) nativeCalls.set(item.callId, key);
    },
  };
}

export async function serveMuseController() {
  const scopedTemp = process.env.TMPDIR;
  const access = JSON.parse(await privateBytes(join(scopedTemp, ACCESS), 1024));
  for await (const request of frames(process.stdin)) {
    if (request.jsonrpc !== '2.0' || !Object.hasOwn(request, 'id')) continue;
    const response = { jsonrpc: '2.0', id: request.id };
    switch (request.method) {
      case 'initialize':
        response.result = { protocolVersion: request.params?.protocolVersion,
          capabilities: { tools: {} }, serverInfo: { name: SERVER, version: '1' } };
        break;
      case 'tools/list':
        response.result = { tools: [{
          name: CONTROLLER,
          description: 'Coordinate with owned conversations. Start with capabilities, then use coordination_inputs to select the current original.',
          inputSchema: { type: 'object', required: ['operation', 'arguments'], additionalProperties: false,
            properties: { operation: { type: 'string' }, arguments: { type: 'object' } } },
        }] };
        break;
      case 'tools/call':
        response.result = request.params?.name === CONTROLLER
          ? await callController(access, request.params.arguments, AbortSignal.timeout(40_000))
          : controllerError('Unknown tool.');
        break;
      case 'ping':
        response.result = {};
        break;
      default:
        response.error = { code: -32601, message: 'Method not found' };
    }
    await writeFrame(process.stdout, response);
  }
}
