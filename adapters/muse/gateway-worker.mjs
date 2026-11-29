import { constants } from 'node:fs';
import { access, realpath, stat, writeFile } from 'node:fs/promises';
import { dirname, isAbsolute, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { BODY, boundedMcpServers } from '../acp/bounded-worker.mjs';
import { controllerBridge, controllerCallKey } from '../acp/controller-bridge.mjs';
import { observeMatrixBody, validObservationCommand } from '../owner-observation.mjs';
import { closed, frames, privateBytes, UUID, writeFrame } from '../worker-pipes.mjs';
import { museCommandId, runMuseTurn } from './turn.mjs';

const schema = 'daimon-gateway.muse-turn/v1';

async function readProfile(path) {
  const raw = JSON.parse(await privateBytes(path, 16 * 1024));
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('Invalid owner Muse worker profile');
  }
  const { trustWorkspace = false, matrixTools, ...profile } = raw;
  if (!closed(profile, ['binary', 'home', 'model', 'provider'])
    || typeof trustWorkspace !== 'boolean'
    || ![profile.binary, profile.home].every(path => typeof path === 'string' && isAbsolute(path))
    || !(await stat(profile.home)).isDirectory()
    || !(profile.provider === 'meta' && profile.model === 'muse-wonder-1.0-contributor'
      || profile.provider === 'echo' && profile.model === null)
    || (matrixTools !== undefined && (!trustWorkspace
      || !closed(matrixTools, ['body', 'matrixStatusCommand'])
      || !closed(matrixTools.body, BODY)
      || !BODY.every(field => typeof matrixTools.body[field] === 'string' && matrixTools.body[field].length > 0)
      || !validObservationCommand(matrixTools.matrixStatusCommand)))) {
    throw new Error('Invalid owner Muse worker profile');
  }
  await access(profile.binary, constants.X_OK);
  return { ...profile, trustWorkspace, matrixTools };
}

async function main() {
  const [mode, path, ...more] = process.argv.slice(2);
  if (!path || more.length || !['--profile', '--check-profile'].includes(mode)) {
    throw new Error('Explicit worker profile required');
  }
  const profile = await readProfile(path);
  if (mode === '--check-profile') return;
  const stop = new AbortController();
  const interrupt = new AbortController();
  const timer = setTimeout(() => stop.abort(), 16 * 60 * 1_000);
  const pipe = frames(process.stdin);
  let bridge;
  try {
    const start = (await pipe.next()).value;
    if (!closed(start, ['schema', 'type', 'inputId', 'sessionId', 'text', 'body',
      'workspace', 'resumeNativeSessionId', ...(start?.controller === true ? ['controller'] : [])])
      || start.schema !== schema || start.type !== 'start'
      || !UUID.test(start.inputId) || !UUID.test(start.sessionId)
      || typeof start.workspace !== 'string' || !isAbsolute(start.workspace)
      || start.workspace !== await realpath(start.workspace)
      || !(await stat(start.workspace)).isDirectory()
      || (start.resumeNativeSessionId !== null && !UUID.test(start.resumeNativeSessionId))) {
      throw new Error('Invalid owned topic execution');
    }
    const correlation = { schema, inputId: start.inputId, sessionId: start.sessionId };
    let controller;
    const started = [];
    if (start.controller === true && profile.matrixTools) {
      const { body, matrixStatusCommand } = profile.matrixTools;
      if (!closed(start.body, BODY) || !BODY.every(field => start.body[field] === body[field])) {
        throw new Error('Muse controller body has changed');
      }
      await observeMatrixBody(matrixStatusCommand, body, stop.signal);
      bridge = await controllerBridge(correlation, process.stdout, stop);
      const [{ command, args, env }] = boundedMcpServers({ body, matrixStatusCommand }, bridge.access);
      const binding = join(dirname(bridge.access.path), 'matrix-binding.json');
      await writeFile(binding, env[0].value, { mode: 0o600, flag: 'wx' });
      controller = {
        server: { transport: 'stdio', command, args: [args[0], '--matrix-mcp-file', binding] },
        key: controllerCallKey,
        started(key) { started.push(key); },
      };
    }
    let observeAcceptance = false;
    const outcome = await runMuseTurn({
      ...profile, cwd: start.workspace, nativeSessionId: start.resumeNativeSessionId ?? undefined,
      env: { HOME: profile.home, PATH: '/usr/bin:/bin' }, text: start.text,
      commandId: museCommandId(), signal: stop.signal, interruptSignal: interrupt.signal,
      controller, timeoutMs: 15 * 60 * 1_000,
      onInputAccepted(nativeSessionId) {
        if (!observeAcceptance) return;
        return writeFrame(process.stdout, {
          ...correlation, type: 'input_accepted', nativeSessionId,
        }, stop.signal);
      },
      async beforeSubmit({ sessionId, commandId }) {
        await writeFrame(process.stdout, {
          ...correlation, type: 'prepare_submission', nativeSessionId: sessionId,
          workspace: start.workspace, commandId, longTurn: true,
          inputAcceptance: true, workAcceptance: true, targetedInterrupt: true,
        }, stop.signal);
        const decision = (await pipe.next()).value;
        const committed = decision?.schema === schema && decision.type === 'submission_decision'
          && decision.inputId === start.inputId && decision.sessionId === start.sessionId
          && decision.committed === true;
        observeAcceptance = committed && decision.observeAcceptance === true;
        if (committed && (bridge || decision.targetedInterrupt === true)) {
          async function* commands() {
            for await (const command of pipe) {
              if (decision.targetedInterrupt === true && command?.type === 'interrupt'
                  && closed(command, ['schema', 'type', 'inputId', 'sessionId'])
                  && Object.entries(correlation).every(([key, value]) => command[key] === value)) {
                interrupt.abort();
                bridge?.interrupt();
                continue;
              }
              yield command;
            }
          }
          const pending = commands();
          if (bridge && observeAcceptance) {
            void bridge.serve(pending, sessionId, async key => {
              for (let attempts = 0; key && attempts < 50 && !interrupt.signal.aborted; attempts++) {
                const index = started.indexOf(key);
                if (index !== -1) {
                  started.splice(index, 1);
                  return true;
                }
                await delay(10, undefined, { signal: stop.signal });
              }
              return false;
            }).catch(() => stop.abort());
          } else {
            void pending.next().then(() => stop.abort(), () => stop.abort());
          }
        }
        return committed;
      },
    });
    await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome });
  } finally {
    clearTimeout(timer);
    await bridge?.close();
    process.stdin.destroy();
  }
}

try { await main(); }
catch { process.exitCode = 1; }
