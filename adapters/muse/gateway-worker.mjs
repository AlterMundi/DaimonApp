import { constants } from 'node:fs';
import { access, lstat, mkdir, realpath, stat, writeFile } from 'node:fs/promises';
import { basename, dirname, isAbsolute, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { retainedImages } from '../acp/images.mjs';
import { closed, frames, privateBytes, UUID, writeFrame } from '../worker-pipes.mjs';
import { homePublisherRegistration, validHomePublisherSelection } from '../home/registration.mjs';
import { deliverReceipts, ledgerOffset, receiptsSince } from './models.mjs';
import { museCommandId, observeMuseCapacity, runMuseTurn, validLeanResume, validSystemPromptAppend } from './turn.mjs';

const GENERATION_SERVER = join(dirname(fileURLToPath(import.meta.url)), 'generation-mcp.mjs');

/**
 * Muse Code's 3D and image tools reach a subscription topic through this
 * stdio MCP server: `muse serve` withholds them, `muse exec` offers them.
 */
function generationServer(profile, workspace) {
  return { command: '/usr/bin/env', args: ['-i', 'PATH=/usr/bin:/bin', `HOME=${profile.home}`, process.execPath,
    GENERATION_SERVER, '--binary', profile.binary, '--home', profile.home, '--model', profile.model,
    '--workspace', workspace] };
}

/** Place the human's retained pictures in the workspace for Muse's tools. */
async function humanImages(workspace, attachments) {
  const images = await retainedImages(attachments);
  const directory = join(workspace, 'telegram_images');
  await mkdir(directory, { recursive: true, mode: 0o700 });
  const paths = [];
  for (const [index, image] of images.entries()) {
    const name = basename(attachments[index].path) + (image.mimeType === 'image/png' ? '.png' : '.jpg');
    const target = join(directory, name);
    if (!(await lstat(target).catch(() => undefined))) {
      await writeFile(target, Buffer.from(image.data, 'base64'), { flag: 'wx', mode: 0o600 });
    }
    paths.push('telegram_images/' + name);
  }
  return { images, paths };
}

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
      ...(Object.hasOwn(start ?? {}, 'topicId') ? ['topicId'] : []),
      ...(Object.hasOwn(start ?? {}, 'attachments') ? ['attachments'] : []),
      ...(Object.hasOwn(start ?? {}, 'outputDirectory') ? ['outputDirectory'] : [])])
      || (start.topicId !== undefined && !/^[1-9][0-9]{0,18}$/.test(start.topicId ?? ''))
      || (start.standingIdentity !== undefined && !validSystemPromptAppend(start.standingIdentity))
      || (start.leanResume !== undefined
        && (start.resumeNativeSessionId === null || !validLeanResume(start.leanResume)))
      || start.schema !== schema || start.type !== 'start'
      || !UUID.test(start.inputId) || !UUID.test(start.sessionId)
      || typeof start.workspace !== 'string' || !isAbsolute(start.workspace)
      || start.workspace !== await realpath(start.workspace)
      || !(await stat(start.workspace)).isDirectory()
      || (start.resumeNativeSessionId !== null && !UUID.test(start.resumeNativeSessionId))
      || (start.outputDirectory !== undefined && (typeof start.outputDirectory !== 'string'
        || !isAbsolute(start.outputDirectory) || !(await stat(start.outputDirectory)).isDirectory()))) {
      throw new Error('Invalid owned topic execution');
    }
    const correlation = { schema, inputId: start.inputId, sessionId: start.sessionId };
    let attached;
    if (start.attachments !== undefined) {
      try {
        attached = await humanImages(start.workspace, start.attachments);
      } catch {
        await writeFrame(process.stdout, { ...correlation, type: 'outcome',
          outcome: { phase: 'not_submitted', reason: 'muse_attachment_unavailable' } }, stop.signal);
        return;
      }
    }
    const text = attached
      ? start.text + '\n\n[Gateway: the human attached ' + attached.paths.length + ' picture(s) to this message. '
        + 'They are shown above and saved in this workspace as ' + attached.paths.join(', ')
        + '. For a 3D model of what one shows, pass its path as image_path to generate_3d_model.]'
      : start.text;
    const generation = profile.provider === 'meta' ? { muse_3d: generationServer(profile, start.workspace) } : {};
    const ledgerStart = await ledgerOffset(start.workspace);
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
      env: { HOME: profile.home, PATH: '/usr/bin:/bin' }, text,
      ...(attached ? { images: attached.images } : {}),
      commandId: museCommandId(), signal: stop.signal, timeoutMs: 15 * 60 * 1_000,
      systemPromptAppend: start.standingIdentity, leanResume: start.leanResume,
      mcpServers: { ...generation, ...(homePublisher ? { home_publisher: {
        command: homePublisher.server.command, args: homePublisher.server.args,
      } } : {}) },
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
    if (start.outputDirectory !== undefined && outcome.phase === 'completed') {
      // The 3D packages this turn's jobs saved go back to the human as files.
      await deliverReceipts(start.workspace, start.outputDirectory,
        await receiptsSince(start.workspace, ledgerStart)).catch(() => []);
    }
    await writeFrame(process.stdout, { ...correlation, type: 'outcome', outcome });
  } finally {
    clearTimeout(timer);
    process.stdin.destroy();
  }
}

try { await main(); }
catch { process.exitCode = 1; }
