import { constants } from 'node:fs';
import { access, realpath, stat } from 'node:fs/promises';
import { isAbsolute } from 'node:path';
import { closed, frames, privateBytes, UUID, writeFrame } from '../worker-pipes.mjs';
import { homePublisherRegistration, validHomePublisherSelection } from '../home/registration.mjs';
import { museCommandId, observeMuseCapacity, runMuseTurn, validLeanResume, validSystemPromptAppend } from './turn.mjs';

const schema = 'daimon-gateway.muse-turn/v1';

async function readProfile(path) {
  const profile = JSON.parse(await privateBytes(path, 16 * 1024));
  const optional = Object.hasOwn(profile ?? {}, 'homePublisher') ? ['homePublisher'] : [];
  if (!closed(profile, ['binary', 'home', 'model', 'provider', ...optional])
    || (optional.length && !validHomePublisherSelection(profile.homePublisher))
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
  if (!path || more.length || !['--profile', '--check-profile', '--observe-capacity'].includes(mode)) {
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
  try {
    const start = (await pipe.next()).value;
    if (!closed(start, ['schema', 'type', 'inputId', 'sessionId', 'text', 'body',
      'workspace', 'resumeNativeSessionId',
      ...(Object.hasOwn(start ?? {}, 'standingIdentity') ? ['standingIdentity'] : []),
      ...(Object.hasOwn(start ?? {}, 'leanResume') ? ['leanResume'] : []),
      ...(Object.hasOwn(start ?? {}, 'topicId') ? ['topicId'] : [])])
      || (start.topicId !== undefined && !/^[1-9][0-9]{0,18}$/.test(start.topicId ?? ''))
      || (start.standingIdentity !== undefined && !validSystemPromptAppend(start.standingIdentity))
      || (start.leanResume !== undefined
        && (start.resumeNativeSessionId === null || !validLeanResume(start.leanResume)))
      || start.schema !== schema || start.type !== 'start'
      || !UUID.test(start.inputId) || !UUID.test(start.sessionId)
      || typeof start.workspace !== 'string' || !isAbsolute(start.workspace)
      || start.workspace !== await realpath(start.workspace)
      || !(await stat(start.workspace)).isDirectory()
      || (start.resumeNativeSessionId !== null && !UUID.test(start.resumeNativeSessionId))) {
      throw new Error('Invalid owned topic execution');
    }
    const correlation = { schema, inputId: start.inputId, sessionId: start.sessionId };
    // Muse refuses per-session MCP admission; the scoped Home publisher is a
    // setting of the host that serves only this topic's turn.
    const homePublisher = start.topicId === undefined ? undefined
      : await homePublisherRegistration(profile.homePublisher, start.topicId, profile.home);
    let reportAcceptance = false;
    let steering = false;
    // Later originals Gateway sends for the running turn, until it starts.
    const pendingSteers = [];
    const steerIds = new Set();
    let submitSteer;
    async function readCommands() {
      for await (const command of pipe) {
        if (!steering || command?.type !== 'steer'
            || !closed(command, ['schema', 'type', 'inputId', 'sessionId', 'id', 'text'])
            || !Object.entries(correlation).every(([name, value]) => command[name] === value)
            || !UUID.test(command.id) || steerIds.has(command.id) || steerIds.size >= 8
            || typeof command.text !== 'string' || !command.text.trim()
            || Buffer.byteLength(command.text) > 16 * 1024) {
          throw new Error('Invalid Muse correction command');
        }
        steerIds.add(command.id);
        const steer = { id: command.id, text: command.text };
        if (submitSteer) await submitSteer(steer);
        else pendingSteers.push(steer);
      }
    }
    const outcome = await runMuseTurn({
      ...profile, cwd: start.workspace, nativeSessionId: start.resumeNativeSessionId ?? undefined,
      env: { HOME: profile.home, PATH: '/usr/bin:/bin' }, text: start.text,
      commandId: museCommandId(), signal: stop.signal, timeoutMs: 15 * 60 * 1_000,
      systemPromptAppend: start.standingIdentity, leanResume: start.leanResume,
      ...(homePublisher ? { mcpServers: { home_publisher: {
        command: homePublisher.server.command, args: homePublisher.server.args,
      } } } : {}),
      async onInputAccepted(nativeSessionId) {
        if (reportAcceptance) {
          await writeFrame(process.stdout, { ...correlation, type: 'input_accepted', nativeSessionId }, stop.signal);
        }
      },
      steers: {
        listen(submit) {
          if (!steering) return undefined;
          submitSteer = submit;
          for (const steer of pendingSteers.splice(0)) void submit(steer);
          return () => { submitSteer = undefined; };
        },
        async onAccepted(id) {
          await writeFrame(process.stdout, { ...correlation, type: 'steer_accepted', ids: [id] }, stop.signal);
        },
      },
      async beforeSubmit({ sessionId, commandId, leanResume }) {
        await writeFrame(process.stdout, {
          ...correlation, type: 'prepare_submission', nativeSessionId: sessionId,
          workspace: start.workspace, commandId, longTurn: true, ...(leanResume ? { leanResume } : {}),
          // Native work on the submitted turn is the acceptance receipt, and
          // MSP turn/steer takes later originals into the running turn.
          inputAcceptance: true, workAcceptance: true, steering: true,
        }, stop.signal);
        const decision = (await pipe.next()).value;
        const committed = decision?.schema === schema && decision.type === 'submission_decision'
          && decision.inputId === start.inputId && decision.sessionId === start.sessionId
          && decision.committed === true;
        if (!committed) return false;
        reportAcceptance = decision.observeAcceptance === true;
        steering = decision.steering === true;
        // Commands after the decision; a closed pipe ends nothing here.
        void readCommands().catch(() => stop.abort());
        if (steering) await writeFrame(process.stdout, { ...correlation, type: 'steer_ready' }, stop.signal);
        return true;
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
