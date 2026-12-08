// Default console selection for new Claude topics.
//
// A Claude topic that has no native session yet, and no entry in the owner's
// console selection, starts on the persistent interactive console in Code Mode
// when the owner profile names a console template ("consoleDefault"). The
// selection is written once (a private per-topic console profile plus its
// topics.json key), so later turns resume the same native session in the same
// console. An existing native session never changes worker here: moving it is
// an owner decision (topics.json), and Claude keeps a session's tool mode for
// its whole life. A topics.json value of false keeps a topic on the SDK worker.
import { mkdir, rename, rm, stat, writeFile } from 'node:fs/promises';
import { basename, dirname, isAbsolute, join } from 'node:path';

import { privateBytes } from '../worker-pipes.mjs';

const TOPIC = /^[1-9][0-9]{0,18}$/;
// Gateway names topic folders "<title>--<chat>-<thread>".
const TOPIC_FOLDER = /--(-?[1-9][0-9]{0,18})-([1-9][0-9]{0,18})$/;
const LOCK_WAIT_MS = 5000;
const LOCK_STALE_MS = 30_000;

function selectedWorkspace(start) {
  return typeof start?.workspace === 'string' && isAbsolute(start.workspace);
}

export function validConsoleDefault(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === 1 && typeof value.template === 'string' && isAbsolute(value.template);
}

async function readSelection(path) {
  try {
    const value = JSON.parse(await privateBytes(path, 16 * 1024));
    if (value === null || typeof value !== 'object' || Array.isArray(value)) throw new Error('Invalid console selection');
    return value;
  } catch (error) {
    if (error?.code === 'ENOENT') return {};
    throw error;
  }
}

async function privateWrite(path, text) {
  const temporary = `${path}.${process.pid}.tmp`;
  await writeFile(temporary, text, { mode: 0o600, flag: 'wx' });
  try {
    await rename(temporary, path);
  } catch (error) {
    await rm(temporary, { force: true });
    throw error;
  }
}

async function withLock(path, action) {
  const lock = path + '.lock';
  const deadline = Date.now() + LOCK_WAIT_MS;
  for (;;) {
    try {
      await mkdir(lock, { mode: 0o700 });
      break;
    } catch (error) {
      if (error?.code !== 'EEXIST') throw error;
      const held = await stat(lock).catch(() => undefined);
      if (held && Date.now() - held.mtimeMs > LOCK_STALE_MS) {
        await rm(lock, { recursive: true, force: true });
        continue;
      }
      if (Date.now() > deadline) throw new Error('Console selection is locked');
      await new Promise(resolve => setTimeout(resolve, 50));
    }
  }
  try {
    return await action();
  } finally {
    await rm(lock, { recursive: true, force: true });
  }
}

/** The console profile a new topic receives from the owner's template. */
export function defaultConsoleProfile(template, start) {
  if (template === null || typeof template !== 'object' || Array.isArray(template)
      || Object.hasOwn(template, 'topicId')) {
    throw new Error('Invalid console template');
  }
  // A console runs in the workspace Gateway selected for this topic, never in
  // the template's or the owner profile's directory: a new topic's console must
  // not land in a shared folder.
  if (!selectedWorkspace(start)) throw new Error('Console default requires the topic workspace');
  const workspace = start.workspace;
  const { workspace: _templateWorkspace, forward, ...profile } = template;
  const selected = { ...profile, workspace, topicId: start.topicId };
  // Code Mode and the shared-workspace lease are the defaults; the template
  // may still opt out of either with an explicit false.
  if (!Object.hasOwn(selected, 'codeMode')) selected.codeMode = true;
  if (!Object.hasOwn(selected, 'workspaceLease')) selected.workspaceLease = true;
  // Late native output reaches Telegram only through the forwarder, which
  // needs the topic's chat and thread. Gateway's topic folders carry them.
  const folder = TOPIC_FOLDER.exec(basename(workspace ?? ''));
  if (forward && typeof forward === 'object' && folder) {
    selected.forward = { ...forward, chat: folder[1], thread: folder[2] };
  }
  return selected;
}

/**
 * Select (once) and return the console profile path for a new Claude topic,
 * or undefined when this turn stays on the SDK worker.
 */
export async function defaultConsoleSelection(ownerProfile, start, topicsPath) {
  if (!validConsoleDefault(ownerProfile?.consoleDefault)) return undefined;
  if (typeof start?.topicId !== 'string' || !TOPIC.test(start.topicId)) return undefined;
  // An existing native session stays with its worker.
  if (start.resume || (Array.isArray(start.resumeAlternates) && start.resumeAlternates.length)
      || start.relocation) {
    return undefined;
  }
  // Only a turn that names the topic's own workspace selects its console. A
  // turn without one (for example a restricted turn) stays on the SDK worker
  // and selects nothing, so the permanent console profile is never written
  // with a fallback directory.
  if (!selectedWorkspace(start)) return undefined;
  const current = await readSelection(topicsPath);
  if (Object.hasOwn(current, start.topicId)) return undefined;
  const template = JSON.parse(await privateBytes(ownerProfile.consoleDefault.template, 16 * 1024));
  const profile = defaultConsoleProfile(template, start);
  if (typeof profile.workspace !== 'string' || !isAbsolute(profile.workspace)
      || !(await stat(profile.workspace)).isDirectory()) {
    throw new Error('Invalid default console workspace');
  }
  const directory = dirname(topicsPath);
  await mkdir(directory, { recursive: true, mode: 0o700 });
  return withLock(topicsPath, async () => {
    const selected = await readSelection(topicsPath);
    if (Object.hasOwn(selected, start.topicId)) {
      return typeof selected[start.topicId] === 'string' ? selected[start.topicId] : undefined;
    }
    const path = join(directory, `default-${start.topicId}.json`);
    const text = JSON.stringify(profile, null, 2) + '\n';
    // A retry after an interrupted selection reuses its own profile; a
    // different file under this name is never replaced.
    const existing = await privateBytes(path, 16 * 1024).catch(error => {
      if (error?.code === 'ENOENT') return undefined;
      throw error;
    });
    if (existing === undefined) {
      await privateWrite(path, text);
    } else if (existing.toString() !== text) {
      throw new Error('A different default console profile exists without a selection');
    }
    await privateWrite(topicsPath, JSON.stringify({ ...selected, [start.topicId]: path }, null, 2) + '\n');
    return path;
  });
}
