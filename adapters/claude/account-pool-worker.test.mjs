import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

// Fake pool slots: two private configuration directories, a fake CLI that
// reports a different account per directory, and a fake SDK. No real login.
const executable = fileURLToPath(new URL('gateway-worker.mjs', import.meta.url));
const helper = fileURLToPath(new URL('account-pool.py', import.meta.url));
const correlation = {
  schema: 'daimon-gateway.claude-turn/v2',
  inputId: 'bd55cfc3-710f-44b8-b778-d15be1b77997',
  sessionId: '3d5ef97e-bd13-4ee1-9f4c-f2807b2b472b',
};
const native = '627b6f7e-50a1-46ad-90d2-684c5faf97c3';
const other = '7da8a4c1-f56b-43f8-ba35-e9d6fa710e64';
const slug = path => path.replace(/[^A-Za-z0-9-]/g, '-');

async function pool(root, operation, request) {
  const child = spawn('/usr/bin/python3', ['-B', helper, operation, join(root, 'pool.json')],
    { stdio: ['pipe', 'pipe', 'inherit'] });
  let out = '';
  child.stdout.on('data', chunk => { out += chunk; });
  child.stdin.end(request ? JSON.stringify(request) : '');
  assert.equal((await once(child, 'close'))[0], 0);
  return out ? JSON.parse(out) : undefined;
}

for (const reason of ['quota', 'balance']) {
test(`a pooled topic resumes its native session on another slot after ${reason}`,
  { timeout: 60_000 }, async () => {
    const root = await mkdtemp(join(tmpdir(), 'claude-pool-worker-'));
    try {
      const slots = ['ai001', 'ai002'].map(slot => join(root, slot, 'config'));
      for (const directory of slots) {
        await mkdir(directory, { recursive: true, mode: 0o700 });
        await chmod(join(directory, '..'), 0o700);
        await chmod(directory, 0o700);
      }
      await mkdir(join(root, 'state'), { mode: 0o700 });
      await chmod(join(root, 'state'), 0o700);
      const cli = join(root, 'claude-fixture');
      const sdk = join(root, 'fixture.mjs');
      const exposure = join(root, 'exposure.jsonl');
      const emailOf = 'const emailOf = dir => dir?.includes("/ai001/") ? "a@example.test"'
        + ' : dir?.includes("/ai002/") ? "b@example.test" : "home@example.test";';
      await writeFile(cli, '#!' + process.execPath + '\n' + emailOf + '\n'
        + 'if (process.argv.slice(2).join(" ") !== "auth status") process.exit(2);\n'
        + 'console.log(JSON.stringify({ loggedIn: true, authMethod: "claude.ai", apiProvider: "firstParty",'
        + ' email: emailOf(process.env.CLAUDE_CONFIG_DIR), apiKeySource: null }));\n', { mode: 0o700 });
      await writeFile(sdk, emailOf + '\n' + [
        "import { appendFile } from 'node:fs/promises';",
        'export const tool = (name) => ({ name });',
        'export const createSdkMcpServer = (description) => description;',
        'export function query({ prompt, options }) {',
        '  return {',
        '    async initializationResult() {',
        "      return { claude_code_version: 'fixture-version', account: {",
        "        email: emailOf(options.env.CLAUDE_CONFIG_DIR), apiProvider: 'firstParty', subscriptionType: 'max' } };",
        '    },',
        '    async supportedCommands() { return []; },',
        "    async mcpServerStatus() { return [{ name: 'matrix', source: 'sdk', status: 'connected', tools: options.mcpServers.matrix.tools }]; },",
        '    async *[Symbol.asyncIterator]() {',
        '      for await (const request of prompt) {',
        '        await appendFile(' + JSON.stringify(exposure) + ', JSON.stringify({ config: options.env.CLAUDE_CONFIG_DIR, resume: options.resume ?? null }) + "\\n");',
        "        yield { type: 'system', subtype: 'status', session_id: request.session_id, user_message_uuids: [request.uuid] };",
        "        yield { type: 'rate_limit_event', session_id: request.session_id, rate_limit_info: { status: 'allowed_warning', rateLimitType: 'five_hour', utilization: 0.4, resetsAt: Math.floor(Date.now() / 1000) + 3600 } };",
        "        yield { type: 'result', subtype: 'success', is_error: false, session_id: request.session_id, result: 'Pooled fixture reply.' };",
        '      }',
        '    },',
        '    close() {},',
        '  };',
        '}',
      ].join('\n'));
      const accounts = [
        { slot: 'ai001', email: 'a@example.test', configurationDirectory: slots[0] },
        { slot: 'ai002', email: 'b@example.test', configurationDirectory: slots[1] },
      ];
      await writeFile(join(root, 'pool.json'), JSON.stringify({ binary: cli, stateDirectory: join(root, 'state'),
        accounts, failover: true }), { mode: 0o600 });
      await chmod(join(root, 'pool.json'), 0o600);
      const body = { beingRef: 'being-test', embodimentId: 'body-test',
        incarnationId: 'incarnation-test', manifestHash: 'manifest-test' };
      const status = { schema: 'dm.runtime.status/v1', integrity: 'ok', manifest_hash: body.manifestHash,
        being_ref: body.beingRef, local_origin: { embodiment_id: body.embodimentId, incarnation_id: body.incarnationId } };
      const selection = join(root, 'profile.json');
      await writeFile(selection, JSON.stringify({
        sdk, cwd: root, home: root, binary: cli, subscriptionEmail: 'home@example.test',
        accountPoolFile: join(root, 'pool.json'), cliVersion: 'fixture-version', model: 'fixture-model',
        matrixStatusCommand: [process.execPath, '-e', 'console.log(process.argv[1])', JSON.stringify(status), '--'],
        body,
      }), { mode: 0o600 });

      async function turn(start) {
        const worker = spawn(process.execPath, [executable, '--profile', selection],
          { env: { HOME: root }, stdio: ['pipe', 'pipe', 'ignore'] });
        const exited = once(worker, 'close');
        const lines = createInterface({ input: worker.stdout })[Symbol.asyncIterator]();
        try {
          worker.stdin.write(JSON.stringify({ ...correlation, type: 'start', humanOriginal: false,
            text: 'Synthetic pooled original.', body, ...start }) + '\n');
          const first = JSON.parse((await lines.next()).value);
          if (first.type !== 'prepare_submission') {
            worker.stdin.end();
            return { first };
          }
          worker.stdin.write(JSON.stringify({ ...correlation, type: 'submission_decision',
            sessionId: correlation.sessionId, committed: true }) + '\n');
          const last = JSON.parse((await lines.next()).value);
          assert.equal((await exited)[0], 0);
          return { first, last };
        } finally {
          worker.kill();
          await exited;
        }
      }
      const exposures = async () => (await readFile(exposure, 'utf8')).trim().split('\n').map(line => JSON.parse(line));

      // A fresh topic takes the first slot with the most headroom.
      const opened = await turn({ freshNativeSessionId: native, resume: null });
      assert.equal(opened.first.nativeSessionId, native, JSON.stringify(opened.first));
      assert.equal(opened.last.outcome.phase, 'completed');
      assert.deepEqual((await exposures()).at(-1), { config: slots[0], resume: null });
      let report = await pool(root, 'report');
      assert.equal(report.slots[0].windows.five_hour.utilization, 0.4);
      assert.equal(report.slots[0].pinnedSessions, 1);
      assert.doesNotMatch(JSON.stringify(report), /example\.test/);

      // The next fresh topic balances onto the unobserved slot.
      await turn({ freshNativeSessionId: other, resume: null });
      assert.deepEqual((await exposures()).at(-1), { config: slots[1], resume: null });

      // The topic has history on its pinned slot before capacity triggers a move.
      const transcript = join(slots[0], 'projects', slug(root), native + '.jsonl');
      await mkdir(join(slots[0], 'projects', slug(root)), { recursive: true, mode: 0o700 });
      await writeFile(transcript, '{"type":"user"}\n', { mode: 0o600 });
      await chmod(transcript, 0o600);
      const resetsAt = Math.floor(Date.now() / 1000) + 3600;
      if (reason === 'quota') {
        await pool(root, 'limit', { native, resetsAt });
      } else {
        await pool(root, 'observe', { native, observations: [
          { window: 'seven_day', status: 'allowed_warning', utilization: 0.79, resetsAt },
        ] });
      }

      // A retained scope that was not recorded under the pinned slot never moves it.
      const refused = await turn({ freshNativeSessionId: other,
        resume: { sessionId: native, scope: 'f'.repeat(64) } });
      assert.deepEqual(refused.first, { ...correlation, type: 'outcome', outcome: {
        phase: 'not_submitted', reason: 'claude_pinned_subscription_scope_unavailable' } });
      assert.deepEqual((await pool(root, 'report')).recentTransitions, []);

      // The exact retained scope moves the same native session to the other slot.
      const moved = await turn({ freshNativeSessionId: other,
        resume: { sessionId: native, scope: opened.first.sessionScope } });
      assert.equal(moved.first.type, 'prepare_submission', JSON.stringify(moved.first));
      assert.equal(moved.first.nativeSessionId, native);
      assert.notEqual(moved.first.sessionScope, opened.first.sessionScope);
      assert.equal(moved.last.outcome.phase, 'completed');
      assert.deepEqual((await exposures()).at(-1), { config: slots[1], resume: native });
      assert.equal(await readFile(join(slots[1], 'projects', slug(root), native + '.jsonl'), 'utf8'),
        '{"type":"user"}\n');
      report = await pool(root, 'report');
      assert.deepEqual(report.recentTransitions.map(row => [row.origin, row.target, row.reason]),
        [['ai001', 'ai002', reason]]);
      assert.equal(report.slots[0].state, reason === 'quota' ? 'limited' : 'available');

      // The recorded new scope resumes on the new slot without another move.
      const continued = await turn({ freshNativeSessionId: other,
        resume: { sessionId: native, scope: moved.first.sessionScope } });
      assert.equal(continued.first.sessionScope, moved.first.sessionScope);
      assert.deepEqual((await exposures()).at(-1), { config: slots[1], resume: native });
      assert.equal((await pool(root, 'report')).recentTransitions.length, 1);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
}
