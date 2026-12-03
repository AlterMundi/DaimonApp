// Move one Claude native transcript to the project directory of a new
// workspace so the same session resumes there. Gateway names the exact
// session and previous directory after an owner-committed topic migration.
import { link, lstat, mkdir, rename, unlink } from 'node:fs/promises';
import { join } from 'node:path';

/** Claude's project directory name for a working directory. */
export function projectSlug(workspace) {
  return workspace.replace(/[^A-Za-z0-9-]/g, '-');
}

async function entry(path) {
  try {
    return await lstat(path);
  } catch (error) {
    if (error?.code === 'ENOENT') return undefined;
    throw error;
  }
}

export class RelocationConflict extends Error {}

/**
 * Idempotently relocate the transcript and its session directory.
 * Returns 'unchanged', 'relocated', 'already' or 'missing'. The transcript keeps
 * its inode: it is hard-linked into the new project directory and only then
 * unlinked from the previous one, so a retry after a crash finishes the move.
 * The previous path no longer names the transcript, closing it to writes from
 * the earlier directory.
 */
export async function relocateTranscript(configDirectory, from, to, sessionId) {
  const source = join(configDirectory, 'projects', projectSlug(from));
  const target = join(configDirectory, 'projects', projectSlug(to));
  if (source === target) return 'unchanged';
  const [oldFile, newFile, oldDir, newDir] = await Promise.all([
    entry(join(source, sessionId + '.jsonl')), entry(join(target, sessionId + '.jsonl')),
    entry(join(source, sessionId)), entry(join(target, sessionId)),
  ]);
  for (const found of [oldFile, newFile]) {
    if (found && !found.isFile()) throw new RelocationConflict('Unexpected native transcript entry');
  }
  for (const found of [oldDir, newDir]) {
    if (found && !found.isDirectory()) throw new RelocationConflict('Unexpected native session entry');
  }
  if (oldDir && newDir) throw new RelocationConflict('Native session directory exists in both workspaces');
  if (oldFile && newFile && (oldFile.ino !== newFile.ino || oldFile.dev !== newFile.dev)) {
    throw new RelocationConflict('Native transcript exists in both workspaces');
  }
  if (!oldFile && !newFile) return 'missing';
  await mkdir(target, { recursive: true, mode: 0o700 });
  if (oldDir) await rename(join(source, sessionId), join(target, sessionId));
  if (!oldFile) return 'already';
  if (!newFile) {
    try {
      await link(join(source, sessionId + '.jsonl'), join(target, sessionId + '.jsonl'));
    } catch (error) {
      if (error?.code === 'EEXIST') throw new RelocationConflict('Native transcript appeared during relocation');
      throw error;
    }
  }
  await unlink(join(source, sessionId + '.jsonl'));
  return 'relocated';
}
