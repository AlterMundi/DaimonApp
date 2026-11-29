import { constants } from 'node:fs';
import { access, realpath, stat } from 'node:fs/promises';
import { isAbsolute } from 'node:path';
import { closed, frames, privateBytes, UUID, writeFrame } from '../worker-pipes.mjs';
import { museCommandId, runMuseTurn } from './turn.mjs';

const schema = 'daimon-gateway.muse-turn/v1';

async function readProfile(path) {
  const raw = JSON.parse(await privateBytes(path, 16 * 1024));
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new Error('Invalid owner Muse worker profile');
  }
  const { trustWorkspace = false, ...profile } = raw;
  if (!closed(profile, ['binary', 'home', 'model', 'provider'])
    || typeof trustWorkspace !== 'boolean'
    || ![profile.binary, profile.home].every(path => typeof path === 'string' && isAbsolute(path))
    || !(await stat(profile.home)).isDirectory()
    || !(profile.provider === 'meta' && profile.model === 'muse-wonder-1.0-contributor'
      || profile.provider === 'echo' && profile.model === null)) {
    throw new Error('Invalid owner Muse worker profile');
  }
  await access(profile.binary, constants.X_OK);
  return { ...profile, trustWorkspace };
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
  try {
    const start = (await pipe.next()).value;
    if (!closed(start, ['schema', 'type', 'inputId', 'sessionId', 'text', 'body',
      'workspace', 'resumeNativeSessionId'])
      || start.schema !== schema || start.type !== 'start'
      || !UUID.test(start.inputId) || !UUID.test(start.sessionId)
      || typeof start.workspace !== 'string' || !isAbsolute(start.workspace)
      || start.workspace !== await realpath(start.workspace)
      || !(await stat(start.workspace)).isDirectory()
      || (start.resumeNativeSessionId !== null && !UUID.test(start.resumeNativeSessionId))) {
      throw new Error('Invalid owned topic execution');
    }
    const correlation = { schema, inputId: start.inputId, sessionId: start.sessionId };
    let observeAcceptance = false;
    const outcome = await runMuseTurn({
      ...profile, cwd: start.workspace, nativeSessionId: start.resumeNativeSessionId ?? undefined,
      env: { HOME: profile.home, PATH: '/usr/bin:/bin' }, text: start.text,
      commandId: museCommandId(), signal: stop.signal, interruptSignal: interrupt.signal, timeoutMs: 15 * 60 * 1_000,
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
        if (committed && decision.targetedInterrupt === true) {
          void (async () => {
            for await (const command of pipe) {
              if (!closed(command, ['schema', 'type', 'inputId', 'sessionId'])
                  || command.type !== 'interrupt'
                  || !Object.entries(correlation).every(([key, value]) => command[key] === value)) {
                throw new Error('Invalid targeted Muse control');
              }
              interrupt.abort();
            }
          })().catch(() => stop.abort());
        }
        return committed;
      },
    });
    await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome });
  } finally {
    clearTimeout(timer);
    process.stdin.destroy();
  }
}

try { await main(); }
catch { process.exitCode = 1; }
