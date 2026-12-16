import { mkdir, readdir, readFile, rename, stat, unlink, writeFile } from 'node:fs/promises';
import { delimiter, isAbsolute, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

import { closed } from '../worker-pipes.mjs';
import { readAgyUsage } from './antigravity-turn.mjs';
import { PROMPT_REFUSAL } from './turn.mjs';

// Google-account rotation for the agy topic worker. The owner profile may name
// an ordered list of accounts, each an agy HOME whose conversation store is
// shared (symlinked) with the others. Only HOME changes per account; every
// other path keeps coming from the primary profile home.

const ACCOUNT_NAME = /^[a-z0-9][a-z0-9_-]{0,39}$/;
const MAX_ACCOUNTS = 8;
const USAGE_TTL_MS = 60_000;
// An account refused for quota with no known reset is skipped this long.
const UNKNOWN_RESET_MS = 10 * 60_000;
const LOCK_WAIT_MS = 30_000;
const LOCK_POLL_MS = 500;
const MAX_LOG_BYTES = 1024 * 1024;
const MAX_ERROR_TEXT = 8192;

/** Validate the optional ordered `accounts` list of an agy owner profile. */
export function validAccounts(value) {
  if (!Array.isArray(value) || !value.length || value.length > MAX_ACCOUNTS) return false;
  const names = new Set();
  const homes = new Set();
  for (const account of value) {
    if (!closed(account, ['name', 'home']) || typeof account.name !== 'string'
        || !ACCOUNT_NAME.test(account.name) || typeof account.home !== 'string'
        || !isAbsolute(account.home) || account.home.includes(delimiter) || account.home.includes('\0')
        || names.has(account.name) || homes.has(account.home)) return false;
    names.add(account.name);
    homes.add(account.home);
  }
  return true;
}

/** agy's quota family of a model: Claude and GPT models share one group. */
export function modelFamily(model) {
  return /claude|gpt/i.test(model ?? '') ? 'claude' : 'gemini';
}

function groupFamily(name) {
  if (/^claude/i.test(name)) return 'claude';
  if (/^gemini/i.test(name)) return 'gemini';
  return undefined;
}

/**
 * The quota of one family in `agy usage --json`: remaining is the smallest
 * bucket fraction (a disabled bucket counts as 0), resetsAtMs the latest
 * future reset among exhausted buckets that name one. Unknown: undefined.
 */
export function familyQuota(usage, family, nowMs = Date.now()) {
  const groups = usage?.status === 'SUCCESS' && usage?.command?.name === 'usage'
    ? usage.command.data?.groups : undefined;
  if (!Array.isArray(groups)) return undefined;
  const matches = groups.filter(group => typeof group?.name === 'string' && groupFamily(group.name) === family);
  if (matches.length !== 1 || !Array.isArray(matches[0].buckets) || !matches[0].buckets.length) return undefined;
  let remaining = 1;
  const resets = [];
  for (const bucket of matches[0].buckets) {
    const fraction = bucket?.disabled === true ? 0 : bucket?.remaining_fraction;
    if (typeof fraction !== 'number' || !Number.isFinite(fraction)) return undefined;
    remaining = Math.min(remaining, fraction);
    const reset = typeof bucket.reset_time === 'string' ? Date.parse(bucket.reset_time) : NaN;
    if (fraction <= 0 && Number.isFinite(reset) && reset > nowMs) resets.push(reset);
  }
  return { remaining: Math.max(0, remaining),
    ...(remaining <= 0 && resets.length ? { resetsAtMs: Math.max(...resets) } : {}) };
}

/** Whether an agy session/prompt error is a provider quota or rate refusal. */
export function quotaRefusal(error) {
  if (!error || typeof error !== 'object') return false;
  if (error.code === 429) return true;
  let text;
  try {
    text = JSON.stringify(error).slice(0, MAX_ERROR_TEXT);
  } catch {
    return false;
  }
  return /RESOURCE_EXHAUSTED|\b429\b|exhausted your quota|quota exceeded|rate limit/i.test(text);
}

function errorText(error) {
  const message = typeof error?.message === 'string' ? error.message : '';
  return message.slice(0, 500);
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code === 'EPERM';
  }
}

/** The per-owner state of the rotation: usage cache, exhaustion marks, lock, log. */
export function rotationDirectory(home) {
  return join(home, '.local', 'state', 'agy-rotation', 'gateway');
}

export class AgyAccounts {
  constructor({ binary, accounts, home, model, path = '/usr/bin:/bin', readUsage = readAgyUsage,
    now = Date.now, lockWaitMs = LOCK_WAIT_MS }) {
    this.binary = binary;
    this.accounts = accounts;
    this.directory = rotationDirectory(home);
    this.family = modelFamily(model);
    this.path = path;
    this.readUsage = readUsage;
    this.now = now;
    this.lockWaitMs = lockWaitMs;
    this.holding = undefined;
  }

  env(account, base) {
    return { ...base, HOME: account.home };
  }

  async prepare() {
    await mkdir(join(this.directory, 'holders'), { recursive: true, mode: 0o700 });
  }

  async state() {
    try {
      const value = JSON.parse(await readFile(join(this.directory, 'state.json'), 'utf8'));
      if (value && typeof value === 'object' && !Array.isArray(value)) {
        return { usage: value.usage ?? {}, exhausted: value.exhausted ?? {} };
      }
    } catch {}
    return { usage: {}, exhausted: {} };
  }

  async update(change) {
    const value = await this.state();
    change(value);
    const now = this.now();
    for (const [key, mark] of Object.entries(value.exhausted)) {
      if (!(mark?.untilMs > now)) delete value.exhausted[key];
    }
    const names = new Set(this.accounts.map(account => account.name));
    for (const name of Object.keys(value.usage)) if (!names.has(name)) delete value.usage[name];
    const temporary = join(this.directory, `state.json.${process.pid}`);
    await writeFile(temporary, JSON.stringify(value), { mode: 0o600 });
    await rename(temporary, join(this.directory, 'state.json'));
  }

  /** The account's quota for this model family (cached briefly), or undefined. */
  async quota(account, { fresh = false, signal } = {}) {
    const now = this.now();
    if (!fresh) {
      const cached = (await this.state()).usage[account.name];
      if (cached && now - cached.atMs >= 0 && now - cached.atMs < USAGE_TTL_MS) {
        return cached.families?.[this.family] ?? undefined;
      }
    }
    let usage;
    try {
      usage = await this.readUsage({ binary: this.binary,
        env: { HOME: account.home, PATH: '/usr/bin:/bin' }, signal });
    } catch {
      usage = undefined;
    }
    const families = {};
    for (const family of ['gemini', 'claude']) {
      const quota = familyQuota(usage, family, now);
      if (quota) families[family] = quota;
    }
    if (!Object.keys(families).length) return undefined;
    await this.update(value => { value.usage[account.name] = { atMs: now, families }; }).catch(() => {});
    return families[this.family];
  }

  async exhaustedUntil(account) {
    const mark = (await this.state()).exhausted[`${account.name}/${this.family}`];
    return mark?.untilMs > this.now() ? mark : undefined;
  }

  async markExhausted(account, resetsAtMs) {
    const known = Number.isFinite(resetsAtMs) && resetsAtMs > this.now();
    const mark = { untilMs: known ? resetsAtMs : this.now() + UNKNOWN_RESET_MS, known };
    await this.update(value => {
      value.exhausted[`${account.name}/${this.family}`] = mark;
      const cached = value.usage[account.name];
      if (cached?.families) cached.families[this.family] = { remaining: 0,
        ...(known ? { resetsAtMs } : {}) };
    }).catch(() => {});
    return mark;
  }

  /**
   * The first account, in profile order and not yet tried, that is not marked
   * exhausted and whose usage shows quota for the model's family; otherwise
   * the first such account whose usage could not be read; otherwise none.
   */
  async select(tried = new Set(), signal) {
    let unknown;
    for (const account of this.accounts) {
      if (tried.has(account.name) || await this.exhaustedUntil(account)) continue;
      const quota = await this.quota(account, { signal });
      if (quota?.remaining > 0) return account;
      if (quota === undefined) unknown ??= account;
    }
    return unknown;
  }

  async holders() {
    const rows = [];
    for (const entry of await readdir(join(this.directory, 'holders'))) {
      const match = /^([1-9][0-9]{0,9})-([0-9]{1,16})-([a-z0-9][a-z0-9_-]{0,39})$/.exec(entry);
      if (!match) continue;
      const pid = Number(match[1]);
      if (pid !== process.pid && !alive(pid)) {
        await unlink(join(this.directory, 'holders', entry)).catch(() => {});
        continue;
      }
      rows.push({ entry, pid, atMs: Number(match[2]), account: match[3] });
    }
    return rows;
  }

  /**
   * Hold the shared store for one account. Workers may share an account; a
   * worker never runs agy for another account while an earlier holder of a
   * different account is alive. Returns the conflicting account on timeout.
   */
  async acquire(name, { waitMs = 0, signal } = {}) {
    const started = this.now();
    for (;;) {
      const atMs = Date.now();
      const entry = `${process.pid}-${atMs}-${name}`;
      const path = join(this.directory, 'holders', entry);
      await writeFile(path, '', { mode: 0o600 });
      const before = (other) => other.atMs < atMs || (other.atMs === atMs && other.pid < process.pid);
      const conflict = (await this.holders()).find(other => other.entry !== entry
        && other.account !== name && before(other));
      if (!conflict) {
        this.holding = path;
        return { account: name };
      }
      await unlink(path).catch(() => {});
      if (this.now() - started >= waitMs) return { conflict: conflict.account };
      await delay(LOCK_POLL_MS, undefined, { signal });
    }
  }

  async release() {
    const path = this.holding;
    this.holding = undefined;
    if (path) await unlink(path).catch(() => {});
  }

  /**
   * Hold `account` or, when another worker holds a different account,
   * join that account if it has quota, else wait a bounded time for the
   * store and then join the holder's account. Undefined when still blocked.
   */
  async hold(account, tried, signal) {
    let result = await this.acquire(account.name, { signal });
    if (result.account) return account;
    let held = this.accounts.find(candidate => candidate.name === result.conflict);
    if (held && !tried.has(held.name) && !await this.exhaustedUntil(held)
        && (await this.quota(held, { signal }))?.remaining > 0) {
      result = await this.acquire(held.name, { waitMs: this.lockWaitMs, signal });
      if (result.account) return held;
    }
    result = await this.acquire(account.name, { waitMs: this.lockWaitMs, signal });
    if (result.account) return account;
    held = this.accounts.find(candidate => candidate.name === result.conflict);
    if (!held) return undefined;
    result = await this.acquire(held.name, { signal });
    return result.account ? held : undefined;
  }

  async log(entry) {
    const path = join(this.directory, 'turns.jsonl');
    try {
      if ((await stat(path)).size > MAX_LOG_BYTES) await rename(path, path + '.1');
    } catch {}
    await writeFile(path, JSON.stringify(entry) + '\n', { flag: 'a', mode: 0o600 }).catch(() => {});
  }

  /** The earliest known reset among accounts, when every account is marked exhausted. */
  async earliestReset() {
    const marks = [];
    for (const account of this.accounts) {
      const mark = await this.exhaustedUntil(account);
      if (!mark) return undefined;
      if (mark.known) marks.push(mark.untilMs);
    }
    return marks.length ? Math.min(...marks) : undefined;
  }

  /**
   * Run one turn on the selected account. A quota refusal marks the account
   * exhausted until its reset; a refusal before any native activity retries
   * the same native session on the next account with quota.
   */
  async run({ attempt, nativeSessionId, committedSession, interrupted, signal, record = {} }) {
    await this.prepare();
    const tried = new Set();
    const attempts = [];
    let account = await this.select(tried, signal) ?? this.accounts[0];
    let outcome;
    let served;
    let sessionId = nativeSessionId;
    for (;;) {
      const held = await this.hold(account, tried, signal);
      if (!held) {
        outcome ??= { phase: 'not_submitted', reason: 'antigravity_account_store_busy' };
        break;
      }
      tried.add(held.name);
      let result;
      try {
        result = await attempt(held, sessionId);
      } finally {
        await this.release();
      }
      const refusal = result?.[PROMPT_REFUSAL];
      attempts.push({ account: held.name, phase: result?.phase,
        ...(refusal ? { error: errorText(refusal.error) } : {}) });
      // A retry that never reached its prompt leaves the earlier refusal as the turn's result.
      if (outcome !== undefined && result?.phase === 'not_submitted') break;
      outcome = result;
      served = held.name;
      if (!refusal || !quotaRefusal(refusal.error)) break;
      const reset = outcome.limit?.resets_at !== undefined ? outcome.limit.resets_at * 1000
        : (await this.quota(held, { fresh: true, signal }).catch(() => undefined))?.resetsAtMs;
      await this.markExhausted(held, reset);
      if (!refusal.beforeWork || interrupted() || committedSession() === undefined || signal?.aborted) break;
      const next = await this.select(tried, signal);
      if (!next) break;
      sessionId = committedSession();
      account = next;
    }
    if (outcome?.phase === 'subscription_limited' && outcome.quotaResumeBound === true) {
      const earliest = await this.earliestReset();
      if (earliest !== undefined) outcome.limit = { ...outcome.limit, resets_at: Math.floor(earliest / 1000) };
    }
    await this.log({ atMs: this.now(), ...record, ...(served ? { account: served } : {}),
      phase: outcome?.phase, attempts });
    return { outcome, account: served };
  }
}

/**
 * The quota-continuation observation across accounts: allowance while the
 * best account has quota for the model's family; otherwise the earliest
 * known reset among the exhausted accounts.
 */
export async function observeAccounts({ binary, accounts, model, readUsage = readAgyUsage, now = Date.now() }) {
  const family = modelFamily(model);
  const quotas = await Promise.all(accounts.map(async account => {
    let usage;
    try {
      usage = await readUsage({ binary, env: { HOME: account.home, PATH: '/usr/bin:/bin' } });
    } catch {
      usage = undefined;
    }
    return { account: account.name, quota: familyQuota(usage, family, now) };
  }));
  let best;
  for (const row of quotas) {
    if (row.quota?.remaining > 0 && (!best || row.quota.remaining > best.quota.remaining)) best = row;
  }
  if (best) {
    return { availableUntilMs: now + 60_000, account: best.account,
      remaining: Math.round(best.quota.remaining * 1000) / 1000 };
  }
  const resets = quotas.map(row => row.quota?.resetsAtMs).filter(Number.isFinite);
  return { availableUntilMs: null, ...(resets.length ? { resetsAtMs: Math.min(...resets) } : {}) };
}
