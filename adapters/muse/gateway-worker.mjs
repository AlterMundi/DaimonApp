import { constants } from 'node:fs';
import { access, realpath, stat } from 'node:fs/promises';
import { isAbsolute } from 'node:path';
import { closed, frames, privateBytes, UUID, writeFrame } from '../worker-pipes.mjs';
import { museController, serveMuseController } from './controller.mjs';
import { museCommandId, observeMuseCapacity, runMuseTurn } from './turn.mjs';

const schema = 'daimon-gateway.muse-turn/v1';

async function readProfile(path) {
  const profile = JSON.parse(await privateBytes(path, 16 * 1024));
  if (!closed(profile, ['binary', 'home', 'model', 'provider'])
    || ![profile.binary, profile.home].every(path => typeof path === 'string' && isAbsolute(path))
    || !(await stat(profile.home)).isDirectory()
    || !(profile.provider === 'meta' && profile.model === 'muse-wonder-1.0-contributor'
      || profile.provider === 'echo' && profile.model === null)) {
    throw new Error('Invalid owner Muse worker profile');
  }
  await access(profile.binary, constants.X_OK);
  return profile;
}

async function main() {
  const [mode, path, ...more] = process.argv.slice(2);
  if (mode === '--controller-mcp' && !path) return serveMuseController();
  const controllerEnabled = mode === '--profile' && more.length === 1 && more[0] === '--controller-v1';
  if (!path || (more.length && !controllerEnabled)
      || !['--profile', '--check-profile', '--observe-capacity'].includes(mode)) {
    throw new Error('Explicit worker profile required');
  }
  const profile = await readProfile(path);
  if (mode === '--check-profile') return;
  if (mode === '--observe-capacity') {
    const observation = await observeMuseCapacity({
      ...profile, cwd: profile.home, env: { HOME: profile.home, PATH: '/usr/bin:/bin' },
    });
    process.stdout.write(JSON.stringify(observation) + '\n');
    return;
  }
  const stop = new AbortController();
  const timer = setTimeout(() => stop.abort(), 16 * 60 * 1_000);
  const pipe = frames(process.stdin);
  let controller;
  try {
    const start = (await pipe.next()).value;
    const fields = ['schema', 'type', 'inputId', 'sessionId', 'text', 'body',
      'workspace', 'resumeNativeSessionId'];
    if (controllerEnabled && start?.controller === true) fields.push('controller');
    if (!closed(start, fields)
      || start.schema !== schema || start.type !== 'start'
      || !UUID.test(start.inputId) || !UUID.test(start.sessionId)
      || typeof start.workspace !== 'string' || !isAbsolute(start.workspace)
      || start.workspace !== await realpath(start.workspace)
      || !(await stat(start.workspace)).isDirectory()
      || (start.resumeNativeSessionId !== null && !UUID.test(start.resumeNativeSessionId))) {
      throw new Error('Invalid owned topic execution');
    }
    const correlation = { schema, inputId: start.inputId, sessionId: start.sessionId };
    if (start.controller === true) controller = await museController(correlation, process.stdout, stop);
    let observeAcceptance = false;
    let receiptSent = false;
    const outcome = await runMuseTurn({
      ...profile, cwd: start.workspace, nativeSessionId: start.resumeNativeSessionId ?? undefined,
      env: { HOME: profile.home, PATH: '/usr/bin:/bin',
        ...(controller ? { TMPDIR: controller.directory } : {}) }, text: start.text,
      sessionConfig: controller?.config,
      ...(controller ? {
        async onNativeTool(item, nativeSessionId) {
          if (!observeAcceptance || !controller.valid(item)) return;
          if (!receiptSent) {
            await writeFrame(process.stdout, {
              ...correlation, type: 'input_accepted', nativeSessionId,
            }, stop.signal);
            receiptSent = true;
          }
          controller.observe(item);
        },
      } : {}),
      commandId: museCommandId(), signal: stop.signal, timeoutMs: 15 * 60 * 1_000,
      async beforeSubmit({ sessionId, commandId }) {
        await writeFrame(process.stdout, {
          ...correlation, type: 'prepare_submission', nativeSessionId: sessionId,
          workspace: start.workspace, commandId, longTurn: true,
          ...(controller ? { inputAcceptance: true, workAcceptance: true } : {}),
        }, stop.signal);
        const decision = (await pipe.next()).value;
        if (decision?.schema !== schema || decision.type !== 'submission_decision'
          || decision.inputId !== start.inputId || decision.sessionId !== start.sessionId
          || decision.committed !== true) return false;
        observeAcceptance = controller && decision.observeAcceptance === true;
        if (observeAcceptance) void controller.serve(pipe, sessionId).catch(() => stop.abort());
        return true;
      },
    });
    await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome });
  } finally {
    clearTimeout(timer);
    process.stdin.destroy();
    await controller?.close();
  }
}

try { await main(); }
catch { process.exitCode = 1; }
