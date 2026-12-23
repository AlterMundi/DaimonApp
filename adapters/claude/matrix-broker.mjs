// The owner selects this command and its binding, not Claude or the input.
import { spawn } from 'node:child_process';
import { once } from 'node:events';

import { inspectMatrixStatus } from '../owner-observation.mjs';
import { frames, writeFrame } from '../worker-pipes.mjs';

// The probe starts the Matrix client from nothing: 7 to 8 s of work on a host
// at twice its cores (2026-12-23). A probe that is cut refuses the person's
// message, so the limit only stops one that hangs. Two of them fit in the
// 125 s a turn has to prepare.
const PROBE_DEADLINE_MS = 30_000;

export function bodyMatches(status, expected) {
  return status?.schema === 'dm.runtime.status/v1'
    && status.integrity === 'ok'
    && status.being_ref === expected.beingRef
    && status.manifest_hash === expected.manifestHash
    && status.local_origin?.embodiment_id === expected.embodimentId
    && status.local_origin?.incarnation_id === expected.incarnationId;
}

/** Build the private status read and Claude's tool over one owner selection. */
export function createMatrixStatusBroker({ command, expectedBody, createSdkMcpServer, tool, signal }) {
  if (!Array.isArray(command) || !command[0]?.startsWith('/') || !expectedBody?.beingRef
      || !expectedBody.embodimentId || !expectedBody.incarnationId || !expectedBody.manifestHash) {
    throw new TypeError('Expected an owner-selected Matrix observation command and body');
  }
  const selectedCommand = [...command];
  const selectedBody = { ...expectedBody };
  const selectedSource = { being_ref: selectedBody.beingRef, embodiment_id: selectedBody.embodimentId };
  const readStatus = () => inspectMatrixStatus(selectedCommand, selectedSource, signal);
  const read = tool('daimon_status', 'Read authenticated metadata for this Matrix body.', {}, async () => {
    try {
      const status = await readStatus();
      if (!bodyMatches(status, selectedBody)) throw new Error('Matrix body changed');
      return { content: [{ type: 'text', text: JSON.stringify(status) }] };
    } catch {
      return { isError: true, content: [{ type: 'text', text: 'Matrix body unavailable.' }] };
    }
  }, { alwaysLoad: true });
  return { readStatus, server: createSdkMcpServer({ name: 'matrix-status', tools: [read] }) };
}

/** Whether the Matrix client a turn would get still answers as the expected body. */
export async function probeFoundation(server, body, cwd, signal, deadlineMs = PROBE_DEADLINE_MS) {
  const deadline = AbortSignal.any([signal, AbortSignal.timeout(deadlineMs)]);
  const child = spawn(server.command, server.args, { cwd, signal: deadline, stdio: ['pipe', 'pipe', 'ignore'] });
  const exited = once(child, 'close').catch(() => undefined);
  const input = frames(child.stdout);
  const send = request => writeFrame(child.stdin, { jsonrpc: '2.0', ...request }, deadline);
  child.stdin.on('error', () => child.kill());
  try {
    await send({ id: 1, method: 'initialize', params: {
      protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'daimon-gateway', version: '2' },
    } });
    const { value: initialized } = await input.next();
    if (initialized?.id !== 1 || initialized.result?.protocolVersion !== '2025-06-18') return false;
    await send({ method: 'notifications/initialized' });
    await send({ id: 2, method: 'tools/call', params: { name: 'daimon_status', arguments: {} } });
    const { value: observed } = await input.next();
    const status = observed?.result;
    return observed?.id === 2 && status?.isError === false && status.structuredContent?.ok === true
      && bodyMatches(status.structuredContent.result, body);
  } finally {
    child.stdin.end();
    child.kill();
    await exited;
  }
}
