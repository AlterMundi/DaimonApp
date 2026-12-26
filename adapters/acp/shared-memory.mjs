import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { readDmkObservation } from '../owner-observation.mjs';
import { closed, privateBytes, UUID } from '../worker-pipes.mjs';

const POOL = /^[a-z][a-z0-9_-]{0,39}$/;
// A cold DMK search takes several seconds; the body check has its own budget.
export const RECALL_TIMEOUT_MS = 30_000;
const SAFE_FIELDS = ['action', 'query', 'pool', 'record_uid', 'offset', 'expected_revision'];

export const recallProperties = {
  action: { type: 'string', enum: ['search', 'read'] },
  query: { type: 'string', maxLength: 256 },
  pool: { type: 'string', maxLength: 40 },
  record_uid: { type: 'string' },
  offset: { type: 'integer', minimum: 0 },
  expected_revision: { type: 'integer', minimum: 1 },
};

export function validSharedMemory(value) {
  return closed(value, ['command', 'bindingFile', 'bodyRef'])
    && Array.isArray(value.command) && value.command.length >= 2 && value.command.length <= 16
    && value.command.every(arg => typeof arg === 'string' && arg.length > 0 && arg.length <= 4096)
    && isAbsolute(value.command[0])
    && typeof value.bindingFile === 'string' && isAbsolute(value.bindingFile)
    && typeof value.bodyRef === 'string' && value.bodyRef.length > 0 && value.bodyRef.length <= 240;
}

/** A recall argument the model can correct; its message is returned to the model. */
export class DmkRequestError extends Error {}

function recallRequest(args) {
  if (!args || typeof args !== 'object' || Array.isArray(args)) {
    throw new DmkRequestError('dmk_recall takes an object of arguments.');
  }
  // Fields outside the catalog (limit, agy's toolSummary) are ignored.
  const request = Object.fromEntries(SAFE_FIELDS.filter(key => args[key] !== undefined)
    .map(key => [key, args[key]]));
  request.action ??= request.record_uid === undefined ? 'search' : 'read';
  const { action, pool, query, record_uid, offset = 0, expected_revision } = request;
  if (pool !== undefined && (typeof pool !== 'string' || !POOL.test(pool))) {
    throw new DmkRequestError('pool must be a pool name returned by search.');
  }
  if (!Number.isSafeInteger(offset) || offset < 0) {
    throw new DmkRequestError('offset must be a non-negative integer.');
  }
  if (expected_revision !== undefined && (!Number.isSafeInteger(expected_revision) || expected_revision < 1)) {
    throw new DmkRequestError('expected_revision must be a positive integer.');
  }
  if (action === 'search') {
    if (typeof query !== 'string' || !query.trim() || Buffer.byteLength(query) > 1024
        || offset !== 0 || record_uid !== undefined || expected_revision !== undefined) {
      throw new DmkRequestError('search needs a non-empty query of at most 1024 bytes and no record_uid, offset or expected_revision.');
    }
  } else if (action === 'read') {
    if (!pool || typeof record_uid !== 'string' || !UUID.test(record_uid) || query !== undefined
        || (offset > 0 && expected_revision === undefined)) {
      throw new DmkRequestError('read needs the pool and record_uid returned by search, no query, and expected_revision for an offset above 0.');
    }
  } else {
    throw new DmkRequestError('action must be search or read.');
  }
  return request;
}

async function memoryBinding(body, selection) {
  const bytes = await privateBytes(selection.bindingFile, 16 * 1024);
  const config = JSON.parse(bytes);
  if (config?.schema !== 'dmk.deep-recall.binding/v1') {
    throw new Error('This DaimonApp needs DMK v4 or later, and the memory binding is of another version: '
      + 'whoever runs this installation updates DMK (docs/tribal-deployment.md)');
  }
  if (config.being_ref !== body.beingRef || config.body_ref !== selection.bodyRef
      || !Array.isArray(config.pools) || !config.pools.length || config.pools.length > 8
      || !config.pools.every(item => typeof item.name === 'string' && POOL.test(item.name))) {
    throw new Error('Shared memory differs from the selected being or body');
  }
  return { bytes, pools: config.pools.map(item => item.name) };
}

export async function sharedMemory(binding, args, signal) {
  const request = recallRequest(args);
  const selection = binding.sharedMemory;
  const { bytes, pools } = await memoryBinding(binding.body, selection);
  // The reader gets a private copy of the bytes checked here, never the
  // owner's path, which could be replaced after the check.
  const directory = await mkdtemp(join(tmpdir(), 'dmk-recall-'));
  try {
    const snapshot = join(directory, 'binding.json');
    await writeFile(snapshot, bytes, { mode: 0o600, flag: 'wx' });
    const result = await readDmkObservation(
      [...selection.command, '--binding', snapshot], request, signal, RECALL_TIMEOUT_MS,
    );
    const { pool } = request;
    if (result?.being_ref !== binding.body.beingRef || result.body_ref !== selection.bodyRef
        || !Array.isArray(result.pools) || result.pools.length > pools.length
        || !result.pools.every(item => pools.includes(item?.pool) && (!pool || pool === item.pool))) {
      throw new Error('DMK response differs from the selected memory binding');
    }
    return result;
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}
