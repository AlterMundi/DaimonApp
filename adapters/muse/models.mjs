// 3D models made for a Muse topic: the result Muse Code's asset_generation
// tool reports, and a resumable job ledger in the topic workspace.
//
// Muse Code saves each finished model package in a new folder under
// <workspace>/generated_models/. Every job the service accepted is recorded in
// <workspace>/.muse-3d-jobs.jsonl with its job ID, also when its files did not
// arrive, so the work can be resumed with status or download instead of
// generating again.
import { appendFile } from 'node:fs/promises';
import { join } from 'node:path';

export const JOB_SCHEMA = 'daimon-gateway.muse-3d-job/v1';
export const JOB_LEDGER = '.muse-3d-jobs.jsonl';
const JOB = /^[A-Za-z0-9_-]{1,128}$/;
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
