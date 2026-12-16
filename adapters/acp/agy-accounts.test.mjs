import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { AgyAccounts, familyQuota, modelFamily, observeAccounts, quotaRefusal, rotationDirectory, validAccounts } from './agy-accounts.mjs';
import { PROMPT_REFUSAL } from './turn.mjs';

export function usageFixture({ gemini = 0.9, claude = 0.9, geminiReset = '2027-01-02T05:30:00Z', disabled = false } = {}) {
  return { status: 'SUCCESS', command: { name: 'usage', data: { groups: [
    { name: 'Gemini Models', description: 'Models within this group: Gemini 4 Neon', buckets: [
      { window: 'weekly', remaining_fraction: gemini, reset_time: geminiReset },
      disabled ? { window: '5h', disabled: true, remaining_fraction: 0.7 }
        : { window: '5h', remaining_fraction: 0.95, reset_time: '2027-01-01T05:30:00Z' }] },
    { name: 'Claude and GPT models', description: 'Models within this group: Claude Sonnet 5.5', buckets: [
      { window: 'weekly', remaining_fraction: claude, reset_time: '2027-01-03T05:30:00Z' }] },
  ] } } };
}

const NOW = Date.parse('2026-12-16T10:00:00Z');

test('accounts are an ordered, closed list of named absolute homes', () => {
  assert.equal(validAccounts([{ name: 'nicolas', home: '/a' }, { name: 'oliva', home: '/b' }]), true);
  for (const invalid of [undefined, [], {}, [{ name: 'a' }], [{ name: 'a', home: 'relative' }],
    [{ name: 'A', home: '/a' }], [{ name: 'a', home: '/a:b' }], [{ name: 'a', home: '/a', token: 'x' }],
    [{ name: 'a', home: '/a' }, { name: 'a', home: '/b' }], [{ name: 'a', home: '/a' }, { name: 'b', home: '/a' }],
    Array.from({ length: 9 }, (_, i) => ({ name: 'a' + i, home: '/h' + i }))]) {
    assert.equal(validAccounts(invalid), false, JSON.stringify(invalid));
  }
});

test('a model belongs to the Claude-and-GPT family or else to Gemini', () => {
  assert.equal(modelFamily('claude-sonnet-5-5'), 'claude');
  assert.equal(modelFamily('gpt-oss-120b'), 'claude');
  assert.equal(modelFamily('gemini-4-neon'), 'gemini');
  assert.equal(modelFamily('gemini-pro-orchestrator'), 'gemini');
});

test('family quota reads the smallest bucket, a disabled bucket as 0, and the latest reset', () => {
  assert.deepEqual(familyQuota(usageFixture({ gemini: 0.4 }), 'gemini', NOW), { remaining: 0.4 });
  // agy 1.5.32 reports the 5h bucket disabled, without a reset, while the weekly limit is hit.
  assert.deepEqual(familyQuota(usageFixture({ gemini: 0, disabled: true }), 'gemini', NOW),
    { remaining: 0, resetsAtMs: Date.parse('2027-01-02T05:30:00Z') });
  assert.deepEqual(familyQuota(usageFixture({ gemini: 0, disabled: true }), 'claude', NOW), { remaining: 0.9 });
  assert.equal(familyQuota(undefined, 'gemini', NOW), undefined);
  assert.equal(familyQuota({ ...usageFixture(), status: 'ERROR' }, 'gemini', NOW), undefined);
});

test('a quota, RESOURCE_EXHAUSTED or 429 prompt error rotates; other errors do not', () => {
  for (const error of [{ code: 429, message: 'Too many' }, { code: -32603, message: 'RESOURCE_EXHAUSTED' },
    { message: 'You have exhausted your quota on this model.' }, { message: 'x', data: { status: 429 } }]) {
    assert.equal(quotaRefusal(error), true, JSON.stringify(error));
  }
  for (const error of [undefined, {}, { code: -32603, message: 'Internal error' }]) {
    assert.equal(quotaRefusal(error), false, JSON.stringify(error));
  }
});

async function fixture(t, usage) {
  const root = await mkdtemp(join(tmpdir(), 'agy-accounts-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const accounts = [{ name: 'first', home: join(root, 'first') }, { name: 'second', home: join(root, 'second') }];
  const reads = [];
  const readUsage = async ({ env }) => {
    reads.push(env.HOME);
    return usage[env.HOME === accounts[0].home ? 'first' : 'second'];
  };
  const rotation = new AgyAccounts({ binary: '/bin/false', accounts, home: root, model: 'gemini-4-neon',
    readUsage, lockWaitMs: 0 });
  await rotation.prepare();
  return { root, accounts, reads, rotation, usage };
}

test('selection picks the first account with quota for the model family and caches the read', async t => {
  const { accounts, reads, rotation, usage } = await fixture(t, {
    first: usageFixture({ gemini: 0, disabled: true }), second: usageFixture({ gemini: 0.5 }) });
  assert.equal((await rotation.select()).name, 'second');
  assert.equal((await rotation.select()).name, 'second');
  assert.deepEqual(reads, [accounts[0].home, accounts[1].home], 'the second selection used the cached reads');
  usage.first = usageFixture();
  assert.equal((await rotation.select()).name, 'second', 'still cached');
  assert.equal((await rotation.select(new Set(['second']))), undefined);
});

test('an account marked exhausted is skipped until its reset', async t => {
  const { accounts, rotation } = await fixture(t, { first: usageFixture(), second: usageFixture() });
  assert.equal((await rotation.select()).name, 'first');
  await rotation.markExhausted(accounts[0], Date.now() + 60_000);
  assert.equal((await rotation.select()).name, 'second');
  assert.equal(await rotation.earliestReset(), undefined, 'another account still has quota');
});

test('a rotation retries the same native session on the next account only before visible output', async t => {
  const { rotation } = await fixture(t, { first: usageFixture(), second: usageFixture() });
  const calls = [];
  const refused = (beforeWork) => Object.assign({ phase: 'uncertain', reason: 'native_result_unconfirmed', sessionId: 's-1' },
    { [PROMPT_REFUSAL]: { error: { code: 429, message: 'RESOURCE_EXHAUSTED' }, beforeWork } });
  let committed;
  const run = (first) => rotation.run({
    attempt: async (account, sessionId) => {
      calls.push([account.name, sessionId]);
      committed = 's-1';
      return account.name === 'first' ? first : { phase: 'completed', sessionId: 's-1', text: 'Done' };
    },
    nativeSessionId: undefined, committedSession: () => committed, interrupted: () => false,
  });
  const rotated = await run(refused(true));
  assert.deepEqual(calls, [['first', undefined], ['second', 's-1']]);
  assert.equal(rotated.account, 'second');
  assert.equal(rotated.outcome.phase, 'completed');

  // After visible output the turn ends with the refusal; the next turn selects the other account.
  await rm(join(rotation.directory, 'state.json'));
  calls.length = 0;
  committed = undefined;
  const ended = await run(refused(false));
  assert.deepEqual(calls, [['first', undefined]]);
  assert.equal(ended.outcome.phase, 'uncertain');
  assert.equal(ended.account, 'first');
  assert.equal((await rotation.select()).name, 'second');
});

test('a refused turn on every account is bound to the earliest known reset', async t => {
  const { rotation } = await fixture(t, { first: usageFixture(), second: usageFixture() });
  const resets = { first: Math.floor(Date.now() / 1000) + 7200, second: Math.floor(Date.now() / 1000) + 3600 };
  const result = await rotation.run({
    attempt: async (account, sessionId) => ({ phase: 'subscription_limited', sessionId: 's-2', terminalObserved: true,
      workObserved: false, quotaResumeBound: true, steerSubmitted: [],
      limit: { window: 'provider_tier', resets_at: resets[account.name] },
      [PROMPT_REFUSAL]: { error: { message: 'You have exhausted your quota on this model.' }, beforeWork: true } }),
    committedSession: () => 's-2', interrupted: () => false,
  });
  assert.equal(result.account, 'second');
  assert.equal(result.outcome.limit.resets_at, resets.second);
});

test('the store is held by one account at a time across workers, and dead holders are dropped', async t => {
  const { accounts, rotation } = await fixture(t, { first: usageFixture(), second: usageFixture() });
  const holders = join(rotation.directory, 'holders');
  // A live worker (another process) holds the first account.
  const other = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 60000)'], { stdio: 'ignore' });
  t.after(() => other.kill('SIGKILL'));
  await writeFile(join(holders, `${other.pid}-1-first`), '');
  assert.deepEqual(await rotation.acquire('second'), { conflict: 'first' });
  assert.deepEqual(await rotation.acquire('first'), { account: 'first' });
  await rotation.release();
  // With quota on the held account, a worker joins it instead of waiting.
  assert.equal((await rotation.hold(accounts[1], new Set())).name, 'first');
  await rotation.release();
  other.kill('SIGKILL');
  await once(other, 'close');
  assert.deepEqual(await rotation.acquire('second'), { account: 'second' });
  await rotation.release();
  assert.deepEqual(await readdir(holders), []);
});

test('the observation across accounts reports the best allowance or the earliest reset', async t => {
  const accounts = [{ name: 'first', home: '/first' }, { name: 'second', home: '/second' }];
  const now = Date.parse('2026-12-16T10:00:00Z');
  const observe = usage => observeAccounts({ binary: '/bin/false', accounts, model: 'gemini-4-neon', now,
    readUsage: async ({ env }) => usage[env.HOME.slice(1)] });
  assert.deepEqual(await observe({ first: usageFixture({ gemini: 0.2 }), second: usageFixture({ gemini: 0.6 }) }),
    { availableUntilMs: now + 60_000, account: 'second', remaining: 0.6 });
  assert.deepEqual(await observe({
    first: usageFixture({ gemini: 0, disabled: true, geminiReset: '2026-12-20T16:52:59Z' }),
    second: usageFixture({ gemini: 0, geminiReset: '2026-12-18T00:00:00Z' }) }),
  { availableUntilMs: null, resetsAtMs: Date.parse('2026-12-18T00:00:00Z') });
  assert.deepEqual(await observe({}), { availableUntilMs: null });
  assert.equal(rotationDirectory('/home/x'), '/home/x/.local/state/agy-rotation/gateway');
});
