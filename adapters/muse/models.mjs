// 3D models made for a Muse topic: the result Muse Code's asset_generation
// tool reports, a resumable job ledger in the topic workspace, and delivery of
// each saved package as Gateway output files.
//
// Muse Code saves each finished model package in a new folder under
// <workspace>/generated_models/. Every job the service accepted is recorded in
// <workspace>/.muse-3d-jobs.jsonl with its job ID, also when its files did not
// arrive, so the work can be resumed with status or download instead of
// generating again.
import { createHash } from 'node:crypto';
import { constants, createReadStream } from 'node:fs';
import { appendFile, copyFile, lstat, open, realpath, writeFile } from 'node:fs/promises';
import { basename, extname, isAbsolute, join, sep } from 'node:path';

export const JOB_SCHEMA = 'daimon-gateway.muse-3d-job/v1';
export const JOB_LEDGER = '.muse-3d-jobs.jsonl';
const JOB = /^[A-Za-z0-9_-]{1,128}$/;
const SHA = /^[0-9a-f]{64}$/;
const MAX_OUTPUT_FILES = 10;
const MAX_LEDGER_READ = 1024 * 1024;
const DOWNLOADED = /^3D model downloaded \((\w+), job ([A-Za-z0-9_-]{1,128}), variant (\w+)\)\./m;
const FILE = /(\/[^\n]+?) \((?:(\w+), )?(\d+) bytes, sha256 ([0-9a-f]{64})\)/g;

/** Parse one asset_generation result. A saved package has saved set. */
export function parseAssetResult(text) {
  if (typeof text !== 'string') return undefined;
  const head = DOWNLOADED.exec(text);
  if (!head) {
    const jobId = /\bjob(?:_id)?[ :=]+([A-Za-z0-9_-]{1,128})/.exec(text)?.[1];
    return jobId && JOB.test(jobId) ? { jobId } : undefined;
  }
  const directory = /^Package directory: (\/.+?)\/?$/m.exec(text)?.[1];
  const [primary] = [...(/^Primary asset: (.+)$/m.exec(text)?.[1] ?? '').matchAll(FILE)];
  if (!directory || !primary) return { jobId: head[2], variant: head[3] };
  const companions = [...(/^Companions: (.+)$/m.exec(text)?.[1] ?? '').matchAll(FILE)]
    .map(([, path, kind, bytes, sha256]) => ({ path, kind: kind ?? 'companion', bytes: Number(bytes), sha256 }));
  const preview = /^Preview: (\/.+?) \(/m.exec(text)?.[1];
  return {
    jobId: head[2], variant: head[3], operation: head[1],
    saved: {
      directory, primary: { path: primary[1], bytes: Number(primary[3]), sha256: primary[4] },
      companions, ...(preview ? { preview } : {}),
    },
  };
}

/** Append one job receipt to the workspace ledger. */
export async function recordJob(workspace, receipt) {
  if (receipt?.schema !== JOB_SCHEMA || !JOB.test(receipt.jobId ?? '')) throw new TypeError('Invalid 3D job receipt');
  await appendFile(join(workspace, JOB_LEDGER), JSON.stringify(receipt) + '\n', { mode: 0o600 });
}

/** The ledger's byte length: receipts appended later belong to the current turn. */
export async function ledgerOffset(workspace) {
  const info = await lstat(join(workspace, JOB_LEDGER)).catch(() => undefined);
  return info?.isFile() ? info.size : 0;
}

/** Receipts appended to the ledger after offset. */
export async function receiptsSince(workspace, offset) {
  let file;
  try {
    file = await open(join(workspace, JOB_LEDGER), constants.O_RDONLY | constants.O_NOFOLLOW);
  } catch {
    return [];
  }
  try {
    const info = await file.stat();
    const length = Math.min(Math.max(0, info.size - offset), MAX_LEDGER_READ);
    if (!info.isFile() || length <= 0) return [];
    const bytes = Buffer.alloc(length);
    await file.read(bytes, 0, length, offset);
    return bytes.toString('utf8').split('\n').flatMap(line => {
      try {
        const receipt = JSON.parse(line);
        return receipt?.schema === JOB_SCHEMA && JOB.test(receipt.jobId ?? '') ? [receipt] : [];
      } catch {
        return [];
      }
    });
  } finally {
    await file.close();
  }
}

async function sha256(path) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(path)) hash.update(chunk);
  return hash.digest('hex');
}

/** A regular file inside root with the recorded digest, when one is recorded. */
async function verifiedFile(root, file) {
  if (!root || typeof file?.path !== 'string' || !isAbsolute(file.path)) return false;
  const info = await lstat(file.path).catch(() => undefined);
  if (!info?.isFile()) return false;
  const real = await realpath(file.path).catch(() => '');
  if (!real.startsWith(root + sep)) return false;
  return file.sha256 === undefined || (SHA.test(file.sha256) && await sha256(real) === file.sha256);
}

function safeName(value) {
  return String(value).replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, 64) || 'file';
}

/**
 * Copy each saved package of the receipts into the turn's output directory:
 * the model and its job receipt first, then the preview, the concept image
 * and the companion files, at most ten files in all. Returns the file names.
 * A package that fails verification stays only where Muse saved it.
 */
export async function deliverReceipts(workspace, outputDirectory, receipts) {
  const models = await realpath(join(workspace, 'generated_models')).catch(() => undefined);
  const images = await realpath(join(workspace, 'generated_images')).catch(() => undefined);
  const delivered = [];
  let remaining = MAX_OUTPUT_FILES;
  for (const receipt of receipts) {
    const saved = receipt.saved;
    if (!saved || remaining < 2 || !await verifiedFile(models, saved.primary)) continue;
    const base = 'muse-3d-' + safeName(receipt.jobId);
    const extra = [];
    if (saved.preview && await verifiedFile(models, { path: saved.preview })) {
      extra.push([saved.preview, base + '-preview' + (extname(saved.preview) || '.png')]);
    }
    if (receipt.conceptImage && await verifiedFile(images, { path: receipt.conceptImage })) {
      extra.push([receipt.conceptImage, base + '-concept' + (extname(receipt.conceptImage) || '.png')]);
    }
    for (const companion of saved.companions ?? []) {
      if (await verifiedFile(models, companion)) {
        extra.push([companion.path, base + '-' + safeName(companion.kind) + '-' + safeName(basename(companion.path))]);
      }
    }
    const copies = [[saved.primary.path, base + (extname(saved.primary.path) || '.glb')],
      ...extra.slice(0, remaining - 2)];
    for (const [from, name] of copies) {
      await copyFile(from, join(outputDirectory, name), constants.COPYFILE_EXCL);
      delivered.push(name);
      remaining -= 1;
    }
    const receiptName = base + '-job.json';
    await writeFile(join(outputDirectory, receiptName), JSON.stringify(receipt, null, 1) + '\n',
      { flag: 'wx', mode: 0o600 });
    delivered.push(receiptName);
    remaining -= 1;
  }
  return delivered;
}
