import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { chmod, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const executable = fileURLToPath(new URL('gateway-worker.mjs', import.meta.url));

async function run(args, home, input = '') {
  const child = spawn(process.execPath, [executable, ...args], {
    env: { HOME: home, PATH: '/usr/bin:/bin' }, stdio: ['pipe', 'pipe', 'pipe'] });
  let stdout = '', stderr = '';
  child.stdout.on('data', data => { stdout += data; });
  child.stderr.on('data', data => { stderr += data; });
  child.stdin.end(input);
  const [code] = await once(child, 'exit');
  return { code, stdout, stderr };
}

async function fixture() {
  const root = await mkdtemp(join(tmpdir(), 'seat-proxy-profile-'));
  const config = join(root, 'body-claude');
  const socket = join(root, 'run', 'claude.sock');
  await mkdir(config, { mode: 0o700 });
  await mkdir(join(root, '.config', 'dm-claude-console'), { recursive: true });
  await writeFile(join(root, '.config', 'dm-claude-console', 'topics.json'), '{}', { mode: 0o600 });
  const cli = join(root, 'claude');
  await writeFile(cli, `#!${process.execPath}
const e = process.env;
const ok = process.argv.slice(2).join(' ') === 'auth status' && e.CLAUDE_CONFIG_DIR === ${JSON.stringify(config)}
  && e.ANTHROPIC_UNIX_SOCKET === ${JSON.stringify(socket)} && e.ANTHROPIC_BASE_URL === 'http://localhost'
  && /^seat-proxy-placeholder/.test(e.CLAUDE_CODE_OAUTH_TOKEN || '') && e.CLAUDE_CODE_SUBSCRIPTION_TYPE === 'team'
  && e.ANTHROPIC_API_KEY === undefined;
if (!ok) process.exit(3);
console.log(JSON.stringify({ loggedIn: true, authMethod: 'oauth_token', apiProvider: 'firstParty' }));
`, { mode: 0o700 });
  const sdk = join(root, 'sdk.mjs');
  await writeFile(sdk, 'export const query = () => {}; export const createSdkMcpServer = () => {}; export const tool = () => {};');
  const profile = {
    sdk, binary: cli, cwd: root, home: root, cliVersion: '2.1.325', model: 'opus',
    seatProxy: { socket, subscriptionType: 'team' }, configurationDirectory: config,
    matrixStatusCommand: ['/bin/false', '--body-status'],
    body: { beingRef: 'dm:being:v1:fixture', embodimentId: 'embodiment:fixture',
            incarnationId: 'incarnation:fixture', manifestHash: 'f'.repeat(64) },
  };
  const path = join(root, 'owner.json');
  const write = async value => { await writeFile(path, JSON.stringify(value), { mode: 0o600 }); await chmod(path, 0o600); };
  await write(profile);
  return { root, path, profile, write };
}

test('a seat-proxied owner profile authenticates through the proxy placeholder only', async () => {
  const { root, path } = await fixture();
  try {
    const checked = await run(['--check-profile', path], root);
    assert.equal(checked.code, 0, checked.stderr + checked.stdout);
    const request = { topicId: '7', inputId: '3d5ef97e-bd13-4ee1-9f4c-f2807b2b472b',
                      sessionId: '627b6f7e-50a1-46ad-90d2-684c5faf97c3', workspace: root };
    const receipt = await run(['--sdk-topic-receipt', path], root, JSON.stringify(request) + '\n');
    assert.equal(receipt.code, 0, receipt.stderr);
    assert.equal(JSON.parse(receipt.stdout).mode, 'sdk');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('a seat-proxied profile cannot also name an account, a pool or a bad socket', async () => {
  const { root, path, profile, write } = await fixture();
  try {
    for (const extra of [{ subscriptionEmail: 'seat@example.test' }, { accountPoolFile: join(root, 'pool.json') },
      { seatProxy: { socket: 'relative.sock', subscriptionType: 'team' } },
      { seatProxy: { socket: profile.seatProxy.socket, subscriptionType: 'free' } }]) {
      await write({ ...profile, ...extra });
      const result = await run(['--check-profile', path], root);
      assert.notEqual(result.code, 0, JSON.stringify(extra));
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
