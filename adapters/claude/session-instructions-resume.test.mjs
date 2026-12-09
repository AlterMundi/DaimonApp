import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { chmod, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

// A topic whose turns start carrying session instructions (the general
// conversation's role rules) keeps its native session: the scope recorded
// without instructions is accepted once as an alias and the instructed scope
// is recorded from then on. Fake CLI, fake SDK, optional fake pool slot.
const executable = fileURLToPath(new URL('gateway-worker.mjs', import.meta.url));
const helper = fileURLToPath(new URL('account-pool.py', import.meta.url));
const correlation = {
  schema: 'daimon-gateway.claude-turn/v2',
  inputId: 'bd55cfc3-710f-44b8-b778-d15be1b77997',
  sessionId: '3d5ef97e-bd13-4ee1-9f4c-f2807b2b472b',
};
const native = '627b6f7e-50a1-46ad-90d2-684c5faf97c3';
const fresh = '7da8a4c1-f56b-43f8-ba35-e9d6fa710e64';
const rules = 'Integrator role fixture: route exact retained input; never replay.';

async function fixture(root, pooled) {
  const slot = join(root, 'ai001', 'config');
  await mkdir(slot, { recursive: true, mode: 0o700 });
  await chmod(join(root, 'ai001'), 0o700);
  await mkdir(join(root, 'state'), { mode: 0o700 });
  const cli = join(root, 'claude-fixture');
  const sdk = join(root, 'fixture.mjs');
  const exposure = join(root, 'exposure.jsonl');
  const emailOf = 'const emailOf = dir => dir?.includes("/ai001/") ? "a@example.test" : "home@example.test";';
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
    '        await appendFile(' + JSON.stringify(exposure) + ', JSON.stringify({ resume: options.resume ?? null,'
      + ' instructed: options.systemPrompt.append.includes(' + JSON.stringify(rules) + ') }) + "\\n");',
    "        yield { type: 'system', subtype: 'status', session_id: request.session_id, user_message_uuids: [request.uuid] };",
    "        yield { type: 'result', subtype: 'success', is_error: false, session_id: request.session_id, result: 'Fixture reply.' };",
    '      }',
    '    },',
    '    close() {},',
    '  };',
    '}',
  ].join('\n'));
  if (pooled) {
    await writeFile(join(root, 'pool.json'), JSON.stringify({ binary: cli, stateDirectory: join(root, 'state'),
      accounts: [{ slot: 'ai001', email: 'a@example.test', configurationDirectory: slot }], failover: false }),
    { mode: 0o600 });
    await chmod(join(root, 'pool.json'), 0o600);
  }
  const body = { beingRef: 'being-test', embodimentId: 'body-test',
    incarnationId: 'incarnation-test', manifestHash: 'manifest-test' };
  const status = { schema: 'dm.runtime.status/v1', integrity: 'ok', manifest_hash: body.manifestHash,
    being_ref: body.beingRef, local_origin: { embodiment_id: body.embodimentId, incarnation_id: body.incarnationId } };
  const selection = join(root, 'profile.json');
  await writeFile(selection, JSON.stringify({
    sdk, cwd: root, home: root, binary: cli, subscriptionEmail: 'home@example.test',
    ...(pooled ? { accountPoolFile: join(root, 'pool.json') } : {}),
    cliVersion: 'fixture-version', model: 'fixture-model',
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
        text: 'Synthetic general turn.', body, freshNativeSessionId: fresh, ...start }) + '\n');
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
  return { turn, exposures };
}

for (const pooled of [false, true]) {
  test(`an instruction-less ${pooled ? 'pooled ' : ''}session resumes once its topic carries instructions`,
    { timeout: 60_000 }, async () => {
      const root = await mkdtemp(join(tmpdir(), 'claude-instructions-'));
      try {
        const { turn, exposures } = await fixture(root, pooled);
        // A session recorded before the topic carried instructions.
        const opened = await turn({ freshNativeSessionId: native, resume: null });
        assert.equal(opened.first.nativeSessionId, native, JSON.stringify(opened.first));
        assert.equal(opened.last.outcome.phase, 'completed');
        assert.deepEqual((await exposures()).at(-1), { resume: null, instructed: false });
        const bare = opened.first.sessionScope;

        // The first instructed turn continues that session and records the
        // instructed scope, naming the scope it continues.
        const aliased = await turn({ sessionInstructions: rules, resume: { sessionId: native, scope: bare } });
        assert.equal(aliased.first.type, 'prepare_submission', JSON.stringify(aliased.first));
        assert.equal(aliased.first.nativeSessionId, native);
        assert.notEqual(aliased.first.sessionScope, bare);
        assert.equal(aliased.first.previousSessionScope, bare);
        assert.equal(aliased.last.outcome.phase, 'completed');
        assert.deepEqual((await exposures()).at(-1), { resume: native, instructed: true });
        const instructed = aliased.first.sessionScope;

        // Later turns resume the instructed scope as an ordinary resume.
        const continued = await turn({ sessionInstructions: rules, resume: { sessionId: native, scope: instructed } });
        assert.equal(continued.first.nativeSessionId, native);
        assert.equal(continued.first.sessionScope, instructed);
        assert.equal(Object.hasOwn(continued.first, 'previousSessionScope'), false);
        assert.deepEqual((await exposures()).at(-1), { resume: native, instructed: true });

        // Only the absent-instructions scope is an alias: other instructions
        // never adopt a session recorded under different ones.
        const other = await turn({ sessionInstructions: 'Other rules.', resume: { sessionId: native, scope: instructed } });
        if (pooled) {
          assert.equal(other.first.type, 'outcome', JSON.stringify(other.first));
          assert.equal(other.first.outcome.phase, 'not_submitted');
        } else {
          assert.equal(other.first.nativeSessionId, fresh, JSON.stringify(other.first));
          assert.equal(Object.hasOwn(other.first, 'previousSessionScope'), false);
        }
      } finally {
        await rm(root, { recursive: true, force: true });
      }
    });
}
