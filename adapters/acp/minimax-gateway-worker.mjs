import { execFile } from 'node:child_process';
import { lstat, realpath } from 'node:fs/promises';
import { dirname, isAbsolute, join } from 'node:path';
import { promisify } from 'node:util';

import { observeMatrixBody, validObservationCommand } from '../owner-observation.mjs';
import { closed, privateBytes } from '../worker-pipes.mjs';
import { BODY, readBodyGuidance, runBoundedWorker, validBoundedProfileTools } from './bounded-worker.mjs';
import { observeMiniMaxCapacity, runMiniMaxTurn } from './minimax-turn.mjs';

const SCHEMA = 'daimon-gateway.minimax-turn/v1';
const exec = promisify(execFile);

async function requireSelectedAccount(profile, env, signal) {
  const { stdout } = await exec(profile.binary, ['provider', 'list', '--json'], {
    cwd: profile.cwd, env, signal, timeout: 12_000, maxBuffer: 32 * 1024,
  });
  const selected = JSON.parse(stdout);
  const active = selected.providers?.filter(provider => provider.active);
  if (selected.minimaxModelSource !== 'token_plan'
      || !Array.isArray(active) || active.length !== 1 || active[0].kind !== 'minimax-oauth') {
    throw new Error('MiniMax Global Token Plan account required');
  }
}

async function run(flag, path) {
  const profile = JSON.parse(await privateBytes(path, 32 * 1024));
  const hostTools = Object.hasOwn(profile ?? {}, 'hostToolDirectory') ? ['hostToolDirectory'] : [];
  if (!validBoundedProfileTools(profile, ['body', 'binary', 'cwd', 'stateRoot', 'bodyGuidanceFile',
    'matrixStatusCommand', ...hostTools])
      || ![profile.binary, profile.cwd, profile.stateRoot, profile.bodyGuidanceFile]
        .every(value => typeof value === 'string' && isAbsolute(value))
      || !validObservationCommand(profile.matrixStatusCommand) || !closed(profile.body, BODY)
      || !BODY.every(key => typeof profile.body[key] === 'string' && profile.body[key].length > 0)) {
    throw new Error('Invalid MiniMax owner profile');
  }
  const state = await lstat(profile.stateRoot);
  if (!state.isDirectory() || state.uid !== process.getuid() || (state.mode & 0o077)
      || await realpath(profile.stateRoot) !== profile.stateRoot
      || await realpath(profile.cwd) !== profile.cwd) {
    throw new Error('Invalid MiniMax state directory or workspace');
  }
  const hostToolDirectory = profile.hostToolDirectory;
  if (hostTools.length) {
    if (typeof hostToolDirectory !== 'string' || !isAbsolute(hostToolDirectory)
        || hostToolDirectory.includes(':') || await realpath(hostToolDirectory) !== hostToolDirectory) {
      throw new Error('Invalid MiniMax host tool directory');
    }
    const tools = await lstat(hostToolDirectory);
    if (!tools.isDirectory() || tools.uid !== process.getuid() || (tools.mode & 0o022)) {
      throw new Error('MiniMax host tool directory must be owner-managed');
    }
  }
  const env = {
    HOME: profile.stateRoot,
    MINIMAX_DATA_DIR: join(profile.stateRoot, '.minimax'),
    PATH: [dirname(process.execPath), '/usr/bin', '/bin', ...hostTools.map(() => hostToolDirectory)].join(':'),
    LANG: 'C.UTF-8',
  };
  if (flag === '--observe-capacity') {
    // Signature, selected account, and fresh ACP quota are sequential reads.
    const signal = AbortSignal.timeout(15_000);
    await observeMatrixBody(profile.matrixStatusCommand, profile.body, signal);
    await requireSelectedAccount(profile, env, signal);
    const observation = await observeMiniMaxCapacity({ ...profile, env, signal });
    process.stdout.write(JSON.stringify(observation) + '\n');
    return;
  }
  await runBoundedWorker(SCHEMA, profile, 'mcp__matrix__interaction_controller', async (input, native) => {
    const { signal } = native;
    await readBodyGuidance(profile.bodyGuidanceFile);
    await observeMatrixBody(profile.matrixStatusCommand, profile.body, signal);
    await requireSelectedAccount(profile, env, signal);
    return runMiniMaxTurn({
      binary: profile.binary, cwd: profile.cwd, env, ...native,
      nativeSessionId: input.resume ?? undefined, text: input.text,
      guidanceFile: profile.bodyGuidanceFile,
    });
  }, { nativeSteering: true });
}

try {
  const [flag, profile, ...extra] = process.argv.slice(2);
  if (!['--profile', '--observe-capacity'].includes(flag) || !profile || extra.length) {
    throw new Error('MiniMax owner profile required');
  }
  await run(flag, profile);
} catch {
  process.exitCode = 1;
}
