import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { once } from 'node:events';
import { randomUUID } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const worker = fileURLToPath(new URL('gateway-worker.mjs', import.meta.url));
const exec = promisify(execFile);

test('subscription verification uses only the selected private config and enforces expiry', async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'claude-subscription-test-')));
  t.after(() => rm(root, { recursive: true, force: true }));
  const config = join(root, 'account');
  const alias = join(root, 'alias');
  const profileFile = join(root, 'profile.json');
  const attempts = join(root, 'attempts');
  const cli = join(root, 'claude');
  const forced = join(root, 'forced');
  const selected = 'account@example.invalid';
  await mkdir(config, { mode: 0o700 });
  await symlink(config, alias);
  await writeFile(cli, `#!${process.execPath}
const fs = require('node:fs');
if (process.argv.slice(2).join(' ') !== 'auth status' || process.env.ANTHROPIC_API_KEY
    || process.env.CLAUDE_CODE_OAUTH_TOKEN) process.exit(1);
fs.appendFileSync(${JSON.stringify(attempts)}, process.env.CLAUDE_CONFIG_DIR + '\\n');
if (process.env.CLAUDE_CONFIG_DIR === ${JSON.stringify(config)}) {
  console.log(JSON.stringify({ loggedIn: true, authMethod: 'claude.ai',
    apiProvider: 'firstParty', email: ${JSON.stringify(selected)} }));
} else {
  console.log(JSON.stringify({ loggedIn: false }));
  process.exitCode = 1;
}
`, { mode: 0o700 });
  await writeFile(forced, `#!${process.execPath}
console.log(JSON.stringify({ loggedIn: true, authMethod: 'claude.ai',
    apiProvider: 'firstParty', email: ${JSON.stringify(selected)} }));
`, { mode: 0o700 });
  const profile = {
    sdk: join(root, 'unused-sdk.mjs'), binary: cli, cwd: root, home: root,
    cliVersion: 'fixture', model: 'sonnet', subscriptionEmail: selected,
    configurationDirectory: config,
    matrixStatusCommand: [join(root, 'unused-matrix')],
    body: { beingRef: 'fixture', embodimentId: 'fixture', incarnationId: 'fixture', manifestHash: 'fixture' },
  };
  const state = async (overrides) => {
    await writeFile(profileFile, JSON.stringify({ ...profile, ...overrides }), { mode: 0o600 });
    const { stdout } = await exec(process.execPath, [worker, '--observe-subscription', profileFile], {
      env: { ANTHROPIC_API_KEY: 'ignored-test-value', CLAUDE_CODE_OAUTH_TOKEN: 'ignored-test-value' },
    });
    return JSON.parse(stdout).state;
  };
  assert.equal(await state({ subscriptionExpiresAt: Math.floor(Date.now() / 1000) + 600 }), 'verified');
  assert.equal(await state({ subscriptionEmail: 'other@example.invalid' }), 'unverified');
  assert.equal(await state({ binary: forced }), 'unverified');
  assert.equal(await state({ configurationDirectory: alias }), 'unverified');
  await chmod(config, 0o755);
  assert.equal(await state({}), 'unverified');
  await chmod(config, 0o700);
  assert.equal(await state({ subscriptionExpiresAt: Math.floor(Date.now() / 1000) }), 'expired');
  const child = spawn(process.execPath, [worker, '--profile', profileFile], { env: {}, timeout: 9000 });
  const result = once(child, 'close');
  let stdout = '';
  child.stdout.setEncoding('utf8').on('data', part => { stdout += part; });
  child.stdin.end(JSON.stringify({
    schema: 'daimon-gateway.claude-turn/v2', type: 'start', inputId: randomUUID(),
    sessionId: randomUUID(), freshNativeSessionId: randomUUID(), resume: null,
    humanOriginal: true, text: 'Fixture original', body: profile.body,
  }) + '\n');
  const [exit] = await result;
  assert.equal(exit, 0);
  assert.deepEqual(JSON.parse(stdout).outcome, {
    phase: 'not_submitted', reason: 'claude_subscription_expired',
  });
  const [verified, empty, mismatch, ...rest] = (await readFile(attempts, 'utf8')).trim().split('\n');
  assert.equal(verified, config);
  assert.match(empty, /daimon-claude-auth-check-/);
  assert.equal(mismatch, config);
  assert.deepEqual(rest, []);
});
