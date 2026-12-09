import { lstat, realpath } from 'node:fs/promises';
import { dirname, isAbsolute, join } from 'node:path';

// An owner profile may name the Gateway's permanent topic workspace root as
// `topicWorkspaceRoot`. Gateway then gives each created topic its own folder
// directly under that root (docs: "Creating a distinct work session"), and
// the worker runs the topic there. Without it the worker keeps its fixed cwd.
export function validTopicWorkspaceRoot(profile) {
  return !Object.hasOwn(profile ?? {}, 'topicWorkspaceRoot')
    || (typeof profile.topicWorkspaceRoot === 'string' && isAbsolute(profile.topicWorkspaceRoot)
      && profile.topicWorkspaceRoot.length <= 4096 && profile.topicWorkspaceRoot !== '/');
}

// The workspace Gateway selected for this turn, or undefined when the worker
// may not run there: the fixed cwd, or one private Gateway-claimed folder
// (owner-only directory holding its .daimon-topic marker) under the root.
export async function selectedWorkspace(profile, requested) {
  if (typeof requested !== 'string' || !isAbsolute(requested) || requested.length > 4096) return undefined;
  if (requested === profile.cwd) return requested;
  const root = profile.topicWorkspaceRoot;
  if (!validTopicWorkspaceRoot(profile) || typeof root !== 'string' || dirname(requested) !== root) return undefined;
  try {
    if (await realpath(root) !== root || await realpath(requested) !== requested) return undefined;
    const [folder, marker] = await Promise.all([lstat(requested), lstat(join(requested, '.daimon-topic'))]);
    const owner = process.getuid();
    if (!folder.isDirectory() || folder.uid !== owner || (folder.mode & 0o077)
        || !marker.isFile() || marker.uid !== owner) return undefined;
  } catch {
    return undefined;
  }
  return requested;
}
