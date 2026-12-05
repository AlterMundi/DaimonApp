import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { chmod, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

// Fixtures for /status of each Claude mode: the SDK worker on a pooled slot,
// the persistent console and the Code Mode console. No real login, no model work.
const executable = fileURLToPath(new URL('gateway-worker.mjs', import.meta.url));
const helper = fileURLToPath(new URL('account-pool.py', import.meta.url));
const native = '627b6f7e-50a1-46ad-90d2-684c5faf97c3';
const slug = path => path.replace(/[^A-Za-z0-9-]/g, '-');
const body = { beingRef: 'being-test', embodimentId: 'body-test',
  incarnationId: 'incarnation-test', manifestHash: 'manifest-test' };

async function privateJson(path, value) {
  await writeFile(path, JSON.stringify(value), { mode: 0o600 });
  await chmod(path, 0o600);
}

async function privateDirectory(path) {
  await mkdir(path, { recursive: true, mode: 0o700 });
  await chmod(path, 0o700);
}

async function run(command, args, input, env) {
  const child = spawn(command, args, { env, stdio: ['pipe', 'pipe', 'pipe'] });
  let out = '';
  let err = '';
  child.stdout.on('data', chunk => { out += chunk; });
  child.stderr.on('data', chunk => { err += chunk; });
  child.stdin.end(input === undefined ? '' : JSON.stringify(input) + '\n');
  const [code] = await once(child, 'close');
  assert.equal(code, 0, err);
  return out ? JSON.parse(out) : undefined;
}

async function transcript(configDirectory, workspace, records) {
  const project = join(configDirectory, 'projects', slug(workspace));
  await mkdir(project, { recursive: true, mode: 0o700 });
  await writeFile(join(project, native + '.jsonl'), records.map(r => JSON.stringify(r)).join('\n') + '\n',
    { mode: 0o600 });
}

const reply = (usage, extra = {}) => ({ type: 'assistant', isSidechain: false,
  message: { role: 'assistant', model: 'claude-opus-5-5', usage }, ...extra });

async function fixture() {
  const root = await mkdtemp(join(tmpdir(), 'claude-status-'));
  const cli = join(root, 'claude-fixture');
  await writeFile(cli, '#!' + process.execPath + '\n'
    + 'if (process.argv[2] === "--version") { console.log("2.1.142 (Claude Code)"); process.exit(0); }\n'
    + 'process.exit(2);\n', { mode: 0o700 });
  const profile = join(root, 'profile.json');
  const base = { sdk: join(root, 'unused-sdk.mjs'), cwd: root, home: root, binary: cli,
    subscriptionEmail: 'home@example.test', cliVersion: '2.1.140', model: 'opus', effort: 'high',
    matrixStatusCommand: [process.execPath, '-e', ''], body };
  return { root, cli, profile, base };
}

const status = (root, profile, request) => run(process.execPath, [executable, '--observe-status', profile],
  request, { HOME: root });

test('SDK topic status names its pool slot, observed windows and context, never the account',
  { timeout: 30_000 }, async () => {
    const { root, cli, profile, base } = await fixture();
    try {
      const slot = join(root, 'ai002', 'config');
      await privateDirectory(join(root, 'ai002'));
      await privateDirectory(slot);
      await privateDirectory(join(root, 'state'));
      await privateJson(join(root, 'pool.json'), { binary: cli, stateDirectory: join(root, 'state'),
        accounts: [{ slot: 'ai001', email: 'home@example.test', configurationDirectory: null },
          { slot: 'ai002', email: 'b@example.test', configurationDirectory: slot }] });
      await privateJson(profile, { ...base, accountPoolFile: join(root, 'pool.json'),
        topicModels: [{ topicId: '42', model: 'sonnet', effort: 'medium' }] });
      const now = Math.floor(Date.now() / 1000);
      // Pin the session to the second slot and record what the provider reported.
      const pool = (operation, request) => run('/usr/bin/python3', ['-B', helper, operation, join(root, 'pool.json')],
        request, {});
      await run('/usr/bin/python3', ['-B', '-c', [
        'import importlib.util, sys',
        'spec = importlib.util.spec_from_file_location("pool", sys.argv[1])',
        'pool = importlib.util.module_from_spec(spec); spec.loader.exec_module(pool)',
        'with pool.Transaction(pool.load_pool(sys.argv[2])) as db:',
        '    db.execute("INSERT INTO pins VALUES(?,?,?,?)", (sys.argv[3], "b@example.test", sys.argv[4], sys.argv[5]))',
      ].join('\n'), helper, join(root, 'pool.json'), native, slot, cli], undefined, {});
      await pool('observe', { native, observations: [
        { window: 'five_hour', status: 'allowed', utilization: 0.38, resetsAt: now + 3600 },
        { window: 'seven_day', status: 'allowed_warning', utilization: 0.81, resetsAt: now + 86400 }] });
      const workspace = join(root, 'work');
      await mkdir(workspace);
      await transcript(slot, workspace, [
        reply({ input_tokens: 10, cache_read_input_tokens: 50_000, cache_creation_input_tokens: 2000, output_tokens: 300 }),
        reply({ input_tokens: 1, output_tokens: 1 }, { isSidechain: true }),
        { type: 'user', message: { role: 'user', content: 'next' } },
      ]);
      const observed = await status(root, profile, { topicId: '42', sessionId: native, workspace });
      assert.deepEqual(observed, {
        mode: 'sdk', model: 'sonnet', effort: 'medium', cliVersion: '2.1.140', sameAccount: false, slot: 'ai002',
        limits: { five_hour: { usedPercent: 38, resetsAt: now + 3600 },
          seven_day: { usedPercent: 81, resetsAt: now + 86400 } },
        context: { tokens: 52_310 },
      });
      assert.doesNotMatch(JSON.stringify(observed), /example\.test/);
      // A fresh topic has no session, slot or context yet.
      assert.deepEqual(await status(root, profile, { topicId: '7', sessionId: null, workspace }),
        { mode: 'sdk', model: 'opus', effort: 'high', cliVersion: '2.1.140', sameAccount: true });
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

for (const codeMode of [false, true]) {
  test(`${codeMode ? 'Code Mode' : 'persistent'} console topic status reports its own selection`,
    { timeout: 30_000 }, async () => {
      const { root, cli, profile, base } = await fixture();
      try {
        await privateJson(profile, base);
        const workspace = join(root, 'console-work');
        const config = join(root, 'console-config');
        await mkdir(workspace);
        await privateDirectory(config);
        const consoleProfile = join(root, 'console.json');
        await privateJson(consoleProfile, { binary: cli, home: root, workspace, topicId: 42, model: 'claude-opus-5-5',
          effort: 'xhigh', subscriptionEmail: 'home@example.test', configurationDirectory: config, body,
          ...(codeMode ? { codeMode: true } : {}) });
        await privateDirectory(join(root, '.config', 'dm-claude-console'));
        await privateJson(join(root, '.config', 'dm-claude-console', 'topics.json'), { 42: consoleProfile });
        await transcript(config, workspace, [reply({ input_tokens: 4, cache_read_input_tokens: 90_000,
          cache_creation_input_tokens: 0, output_tokens: 96 })]);
        assert.deepEqual(await status(root, profile, { topicId: '42', sessionId: native, workspace: root }), {
          mode: codeMode ? 'code_mode' : 'console', model: 'claude-opus-5-5', effort: 'xhigh',
          cliVersion: '2.1.142', sameAccount: true, context: { tokens: 90_100 },
        });
      } finally {
        await rm(root, { recursive: true, force: true });
      }
    });
}
