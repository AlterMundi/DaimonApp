import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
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

test('a pooled topic balances, records window usage and resumes its native session on another slot',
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

      // The first slot reaches its quota after the topic recorded history there.
      const transcript = join(slots[0], 'projects', slug(root), native + '.jsonl');
      await mkdir(join(slots[0], 'projects', slug(root)), { recursive: true, mode: 0o700 });
      await writeFile(transcript, '{"type":"user"}\n', { mode: 0o600 });
      await chmod(transcript, 0o600);
      await pool(root, 'limit', { native, resetsAt: Math.floor(Date.now() / 1000) + 3600 });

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
      assert.deepEqual(report.recentTransitions.map(({ origin, target }) => [origin, target]), [['ai001', 'ai002']]);
      assert.equal(report.slots[0].state, 'limited');

      // The recorded new scope resumes on the new slot without another move.
      const continued = await turn({ freshNativeSessionId: other,
        resume: { sessionId: native, scope: moved.first.sessionScope } });
      assert.equal(continued.first.sessionScope, moved.first.sessionScope);
      assert.deepEqual((await exposures()).at(-1), { config: slots[1], resume: native });
      const after = await pool(root, 'report');
      assert.equal(after.recentTransitions.length, 1);
      // The move followed the broker's recorded decision and its journal row
      // reached `resumed` when the session next started on the new slot.
      assert.deepEqual(after.recentTransfers.map(({ origin, target, step }) => [origin, target, step]),
        [['ai001', 'ai002', 'resumed']]);
      assert.ok(after.recentTransfers[0].decision >= 1);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

test('quota capacity is read for the pinned pool slot and the failover slot, not the profile account',
  { timeout: 60_000 }, async () => {
    const root = await mkdtemp(join(tmpdir(), 'claude-pool-capacity-'));
    try {
      const slots = ['ai001', 'ai002', 'ai003'].map(slot => join(root, slot, 'config'));
      for (const directory of slots) {
        await mkdir(directory, { recursive: true, mode: 0o700 });
        await chmod(join(directory, '..'), 0o700);
        await chmod(directory, 0o700);
      }
      await mkdir(join(root, 'state'), { mode: 0o700 });
      await chmod(join(root, 'state'), 0o700);
      const cli = join(root, 'claude-fixture');
      const sdk = join(root, 'fixture.mjs');
      const emailOf = 'const emailOf = dir => dir?.includes("/ai001/") ? "a@example.test"'
        + ' : dir?.includes("/ai002/") ? "b@example.test" : dir?.includes("/ai003/") ? "c@example.test"'
        + ' : "home@example.test";';
      await writeFile(cli, '#!' + process.execPath + '\n' + emailOf + '\n'
        + 'if (process.argv.slice(2).join(" ") !== "auth status") process.exit(2);\n'
        + 'console.log(JSON.stringify({ loggedIn: true, authMethod: "claude.ai", apiProvider: "firstParty",'
        + ' email: emailOf(process.env.CLAUDE_CONFIG_DIR), apiKeySource: null }));\n', { mode: 0o700 });
      // Each account reports its own five-hour usage: the profile account is
      // idle, the pinned slot is exhausted, the broker's first unverified
      // candidate (ai003) is exhausted too and the last slot has room.
      await writeFile(sdk, emailOf + '\n' + [
        'const used = { "home@example.test": 0, "a@example.test": 100, "b@example.test": 30, "c@example.test": 100 };',
        'export function query({ prompt, options }) {',
        '  const email = emailOf(options.env.CLAUDE_CONFIG_DIR);',
        '  const resets = new Date(Date.now() + 3600_000).toISOString();',
        '  return {',
        '    async initializationResult() {',
        "      return { claude_code_version: 'fixture-version', account: { email, apiProvider: 'firstParty', subscriptionType: 'max' } };",
        '    },',
        "    async supportedCommands() { return [{ name: 'usage' }]; },",
        '    async *[Symbol.asyncIterator]() {',
        '      for await (const request of prompt) {',
        "        if (request.message.content !== '/usage') return;",
        "        yield { type: 'assistant', usage_report: { rate_limits: { limits: [",
        "          { kind: 'session', group: 'session', percent: used[email], resets_at: resets },",
        "          { kind: 'weekly_all', group: 'weekly', percent: 10, resets_at: resets }] } } };",
        "        yield { type: 'result', subtype: 'success', is_error: false, local_command: 'usage', duration_api_ms: 0 };",
        '      }',
        '    },',
        '    close() {},',
        '  };',
        '}',
      ].join('\n'));
      const accounts = [
        { slot: 'ai001', email: 'a@example.test', configurationDirectory: slots[0] },
        { slot: 'ai003', email: 'c@example.test', configurationDirectory: slots[2] },
        { slot: 'ai002', email: 'b@example.test', configurationDirectory: slots[1] },
      ];
      const writePool = async failover => {
        await writeFile(join(root, 'pool.json'), JSON.stringify({ binary: cli, stateDirectory: join(root, 'state'),
          accounts, failover }), { mode: 0o600 });
        await chmod(join(root, 'pool.json'), 0o600);
      };
      await writePool(false);
      const selection = join(root, 'profile.json');
      await writeFile(selection, JSON.stringify({
        sdk, cwd: root, home: root, binary: cli, subscriptionEmail: 'home@example.test',
        accountPoolFile: join(root, 'pool.json'), cliVersion: 'fixture-version', model: 'fixture-model',
        matrixStatusCommand: [process.execPath, '-e', 'console.log("{}")'],
        body: { beingRef: 'being-test', embodimentId: 'body-test', incarnationId: 'incarnation-test',
          manifestHash: 'manifest-test' },
      }), { mode: 0o600 });
      // The session is pinned to ai001, a different account than the profile's.
      const pinned = await pool(root, 'select', { home: root, workspace: root, native, resumed: false,
        original: { email: 'home@example.test', configurationDirectory: null, binary: cli } });
      assert.equal(pinned.slot, 'ai001');
      await pool(root, 'limit', { native, resetsAt: Math.floor(Date.now() / 1000) + 3600 });

      async function observe(...args) {
        const worker = spawn(process.execPath, [executable, ...args.splice(0, 1), selection, ...args],
          { env: { HOME: root }, stdio: ['ignore', 'pipe', 'ignore'] });
        let out = '';
        worker.stdout.on('data', chunk => { out += chunk; });
        assert.equal((await once(worker, 'close'))[0], 0);
        return JSON.parse(out);
      }
      const profileRead = await observe('--observe-runtime', '7');
      assert.equal(profileRead.session.available, 100);
      assert.equal(profileRead.slot, undefined);
      const slotRead = await observe('--observe-runtime', '7', native);
      assert.equal(slotRead.session.available, 0, 'the pinned slot, not the idle profile account');
      assert.equal(slotRead.slot, 'ai001');
      assert.deepEqual(await observe('--observe-failover', '7', native), {}, 'failover is off');
      await writePool(true);
      const failover = await observe('--observe-failover', '7', native);
      // The decision first chose ai003 (unknown reading); its own /usage read
      // showed no room, so the next decision chose ai002, which verified.
      assert.equal(failover.slot, 'ai002');
      assert.equal(failover.session.available, 70);
      assert.equal(failover.decision.schema, 'claude-pool-decision/v1');
      assert.equal(failover.decision.action, 'transfer');
      assert.equal(failover.decision.target, 'ai002');
      assert.ok(failover.decision.revision >= 2);
      assert.doesNotMatch(JSON.stringify([slotRead, failover]), /example\.test/);
      // Observation commits nothing: the session stays pinned to ai001.
      const report = await pool(root, 'report');
      assert.equal(report.slots.find(slot => slot.slot === 'ai001').pinnedSessions, 1);
      assert.equal(report.recentTransitions.length, 0);
      assert.equal(report.recentTransfers.length, 0);
      assert.equal(report.slots.find(slot => slot.slot === 'ai003').state, 'limited');
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

test('an early SDK move that cannot commit runs the turn on the usable origin; one that commits moves it',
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
        // Every fixture turn is automatic (humanOriginal: false); this test covers move
        // mechanics, so the pool breaker's bounds (account-pool-test.py) are raised.
        accounts, failover: true, proactiveMoves: true, breaker: { turns: 1000 } }), { mode: 0o600 });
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

      const opened = await turn({ freshNativeSessionId: native, resume: null });
      assert.equal(opened.last.outcome.phase, 'completed');
      const directory = join(slots[0], 'projects', slug(root));
      await mkdir(directory, { recursive: true, mode: 0o700 });
      await writeFile(join(directory, native + '.jsonl'), '{"type":"user"}\n', { mode: 0o600 });
      await chmod(join(directory, native + '.jsonl'), 0o600);
      // The other slot already holds a different history for this session, so the copy cannot commit.
      const conflict = join(slots[1], 'projects', slug(root));
      await mkdir(conflict, { recursive: true, mode: 0o700 });
      await writeFile(join(conflict, native + '.jsonl'), '{"type":"other"}\n', { mode: 0o600 });
      await chmod(join(conflict, native + '.jsonl'), 0o600);
      const nearlyFull = () => pool(root, 'observe', { native, observations: [{ window: 'five_hour',
        status: 'allowed_warning', utilization: 0.92, resetsAt: Math.floor(Date.now() / 1000) + 3600 }] });
      await nearlyFull();
      const resume = { sessionId: native, scope: opened.first.sessionScope };
      const stayed = await turn({ freshNativeSessionId: other, resume });
      assert.equal(stayed.first.type, 'prepare_submission', JSON.stringify(stayed.first));
      assert.equal(stayed.first.sessionScope, opened.first.sessionScope);
      assert.equal(stayed.last.outcome.phase, 'completed');
      assert.deepEqual((await exposures()).at(-1), { config: slots[0], resume: native });
      assert.deepEqual((await pool(root, 'report')).recentTransitions, []);

      // An early offer for a retained scope this profile cannot prove (for
      // example after a scope input changed) continues on the usable origin's
      // rules: the input is held for the owner, never as a capacity wait.
      await nearlyFull();
      const drifted = await turn({ freshNativeSessionId: other, resume: { sessionId: native, scope: 'e'.repeat(64) } });
      assert.deepEqual(drifted.first, { ...correlation, type: 'outcome', outcome: {
        phase: 'not_submitted', reason: 'claude_resume_scope_unproved' } });
      assert.deepEqual((await pool(root, 'report')).recentTransitions, []);

      // Without the conflict the same early offer commits before any refusal.
      await rm(join(conflict, native + '.jsonl'));
      await nearlyFull();
      const moved = await turn({ freshNativeSessionId: other, resume });
      assert.equal(moved.first.type, 'prepare_submission', JSON.stringify(moved.first));
      assert.notEqual(moved.first.sessionScope, opened.first.sessionScope);
      assert.equal(moved.last.outcome.phase, 'completed');
      assert.deepEqual((await exposures()).at(-1), { config: slots[1], resume: native });
      assert.deepEqual((await pool(root, 'report')).recentTransitions.map(({ origin, target, reason }) =>
        [origin, target, reason]), [['ai001', 'ai002', 'headroom']]);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

test('a usable slot with an unknown retained scope holds for the owner; listed earlier DMK commands resume and move',
  { timeout: 60_000 }, async () => {
    const root = await mkdtemp(join(tmpdir(), 'claude-pool-dmk-'));
    try {
      const [slot, spare] = ['ai001', 'ai002'].map(name => join(root, name, 'config'));
      for (const directory of [slot, spare]) {
        await mkdir(directory, { recursive: true, mode: 0o700 });
        await chmod(join(directory, '..'), 0o700);
        await chmod(directory, 0o700);
      }
      await mkdir(join(root, 'state'), { mode: 0o700 });
      await chmod(join(root, 'state'), 0o700);
      const cli = join(root, 'claude-fixture');
      const recall = join(root, 'recall.json');
      const sdk = join(root, 'fixture.mjs');
      const exposure = join(root, 'exposure.jsonl');
      const emailOf = 'const emailOf = dir => dir?.includes("/ai002/") ? "b@example.test" : "a@example.test";';
      await writeFile(cli, '#!' + process.execPath + '\n' + emailOf + '\n'
        + 'if (process.argv.slice(2).join(" ") !== "auth status") process.exit(2);\n'
        + 'console.log(JSON.stringify({ loggedIn: true, authMethod: "claude.ai", apiProvider: "firstParty",'
        + ' email: emailOf(process.env.CLAUDE_CONFIG_DIR), apiKeySource: null }));\n', { mode: 0o700 });
      await writeFile(sdk, emailOf + '\n' + [
        "import { appendFile } from 'node:fs/promises';",
        "import { existsSync, readFileSync } from 'node:fs';",
        // What the memory server gives: DMK v3's two names unless a test says otherwise.
        'const recall = () => existsSync(' + JSON.stringify(recall) + ') ? JSON.parse(readFileSync(' + JSON.stringify(recall) + ')) : ["dmk_recall", "hmk_recall"];',
        'export const tool = (name) => ({ name });',
        'export const createSdkMcpServer = (description) => description;',
        'export function query({ prompt, options }) {',
        '  return {',
        '    async initializationResult() {',
        "      return { claude_code_version: 'fixture-version', account: {",
        "        email: emailOf(options.env.CLAUDE_CONFIG_DIR), apiProvider: 'firstParty', subscriptionType: 'max' } };",
        '    },',
        '    async supportedCommands() { return []; },',
        "    async mcpServerStatus() { return [{ name: 'matrix', source: 'sdk', status: 'connected', tools: options.mcpServers.matrix.tools },",
        "      { name: 'hmk', source: 'dynamic', status: 'connected', tools: recall().map(name => ({ name })) }]; },",
        '    async *[Symbol.asyncIterator]() {',
        '      for await (const request of prompt) {',
        '        await appendFile(' + JSON.stringify(exposure) + ', JSON.stringify({ config: options.env.CLAUDE_CONFIG_DIR, resume: options.resume ?? null, dmk: options.mcpServers.hmk?.args?.at(-3) ?? null }) + "\\n");',
        "        yield { type: 'system', subtype: 'status', session_id: request.session_id, user_message_uuids: [request.uuid] };",
        "        yield { type: 'result', subtype: 'success', is_error: false, session_id: request.session_id, result: 'Fixture reply.' };",
        '      }',
        '    },',
        '    close() {},',
        '  };',
        '}',
      ].join('\n'));
      await writeFile(join(root, 'pool.json'), JSON.stringify({ binary: cli, stateDirectory: join(root, 'state'),
        accounts: [{ slot: 'ai001', email: 'a@example.test', configurationDirectory: slot }], failover: true }),
      { mode: 0o600 });
      await chmod(join(root, 'pool.json'), 0o600);
      const body = { beingRef: 'being-test', embodimentId: 'body-test',
        incarnationId: 'incarnation-test', manifestHash: 'manifest-test' };
      const status = { schema: 'dm.runtime.status/v1', integrity: 'ok', manifest_hash: body.manifestHash,
        being_ref: body.beingRef, local_origin: { embodiment_id: body.embodimentId, incarnation_id: body.incarnationId } };
      const bindingFile = join(root, 'dmk-binding.json');
      await writeFile(bindingFile, JSON.stringify({ schema: 'hmk.deep-recall.binding/v1',
        being_ref: body.beingRef, body_ref: 'body-dmk' }), { mode: 0o600 });
      const before = ['/usr/bin/python3', '/runtime/previous/dmk_mcp.py'];
      const current = ['/usr/bin/python3', '/runtime/current/dmk_mcp.py'];
      const selection = join(root, 'profile.json');
      const profile = async extra => {
        await rm(selection, { force: true });
        await writeFile(selection, JSON.stringify({
          sdk, cwd: root, home: root, binary: cli, subscriptionEmail: 'a@example.test',
          accountPoolFile: join(root, 'pool.json'), cliVersion: 'fixture-version', model: 'fixture-model',
          matrixStatusCommand: [process.execPath, '-e', 'console.log(process.argv[1])', JSON.stringify(status), '--'],
          body, ...extra,
        }), { mode: 0o600 });
      };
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

      await profile({ sharedDmk: { command: before, bindingFile, bodyRef: 'body-dmk' } });
      const opened = await turn({ freshNativeSessionId: native, resume: null });
      assert.equal(opened.first.type, 'prepare_submission', JSON.stringify(opened.first));
      assert.equal(opened.last.outcome.phase, 'completed');
      const recorded = { sessionId: native, scope: opened.first.sessionScope };

      // An upgraded DMK runtime changes the scope. The usable slot does not
      // pretend to wait for capacity, and the session is not declared gone:
      // the input is held for an owner configuration fix.
      await profile({ sharedDmk: { command: current, bindingFile, bodyRef: 'body-dmk' } });
      const refused = await turn({ freshNativeSessionId: other, resume: recorded });
      assert.deepEqual(refused.first, { ...correlation, type: 'outcome', outcome: {
        phase: 'not_submitted', reason: 'claude_resume_scope_unproved' } });

      // A listed earlier command resumes the same native session on the new runtime.
      await profile({ sharedDmk: { command: current, bindingFile, bodyRef: 'body-dmk' }, dmkResumeCommands: [before] });
      const resumed = await turn({ freshNativeSessionId: other, resume: recorded });
      assert.equal(resumed.first.type, 'prepare_submission', JSON.stringify(resumed.first));
      assert.equal(resumed.first.nativeSessionId, native);
      assert.equal(resumed.first.sessionScope, recorded.scope);
      assert.equal(resumed.last.outcome.phase, 'completed');
      assert.equal((await exposures()).at(-1).resume, native);

      // The conversion wrote the binding again, so the first session's scope covers other bytes. A
      // private copy of the earlier ones resumes it, with the earlier command or the current one.
      await writeFile(recall, JSON.stringify(['dmk_recall']));
      const text = await readFile(bindingFile, 'utf8');
      await writeFile(bindingFile, JSON.stringify({ schema: 'dmk.deep-recall.binding/v1',
        being_ref: body.beingRef, body_ref: 'body-dmk' }, null, 2) + '\n');
      const earlier = join(root, 'dmk-binding.earlier.json');
      await writeFile(earlier, text, { mode: 0o600 });
      // Earlier bytes are never served, so a schema that nothing reads any more is no reason to refuse.
      const former = join(root, 'dmk-binding.former.json');
      await writeFile(former, text.replace('.deep-recall.', '.former.'), { mode: 0o600 });
      const long = ['/usr/bin/env', ...Array.from({ length: 8 }, (_, n) => `NAME_${n}=value`), ...current];
      const moved4 = { sharedDmk: { command: long, bindingFile, bodyRef: 'body-dmk' }, dmkResumeCommands: [before, current] };
      await profile(moved4);
      const unproved = await turn({ freshNativeSessionId: other, resume: recorded });
      assert.equal(unproved.first.outcome?.reason, 'claude_resume_scope_unproved', JSON.stringify(unproved.first));
      await profile({ ...moved4, dmkResumeBindings: [former, earlier] });
      for (const unlike of [text.replace('body-dmk', 'another-body'),
        JSON.stringify({ ...JSON.parse(text), pools: [{ name: 'another', path: '/another' }] })]) {
        await writeFile(earlier, unlike);
        await assert.rejects(turn({ freshNativeSessionId: other, resume: recorded })); // it proves nothing: no frame
      }
      await writeFile(earlier, text);
      const kept = await turn({ freshNativeSessionId: other, resume: recorded });
      assert.equal(kept.first.type, 'prepare_submission', JSON.stringify(kept.first));
      assert.equal(kept.first.nativeSessionId, native);
      assert.equal(kept.last.outcome.phase, 'completed');

      // A quota move of that session proves the same scope, of an earlier command and binding.
      await rm(join(root, 'pool.json'));
      await writeFile(join(root, 'pool.json'), JSON.stringify({ binary: cli, stateDirectory: join(root, 'state'),
        accounts: [{ slot: 'ai001', email: 'a@example.test', configurationDirectory: slot },
          { slot: 'ai002', email: 'b@example.test', configurationDirectory: spare }], failover: true,
        // Automatic fixture turns; the pool breaker's bounds are covered in account-pool-test.py.
        breaker: { turns: 1000 } }),
      { mode: 0o600 });
      const history = join(slot, 'projects', root.replace(/[^A-Za-z0-9-]/g, '-'));
      await mkdir(history, { recursive: true, mode: 0o700 });
      await writeFile(join(history, native + '.jsonl'), '{"type":"user"}\n', { mode: 0o600 });
      await chmod(join(history, native + '.jsonl'), 0o600);
      await pool(root, 'limit', { native, resetsAt: Math.floor(Date.now() / 1000) + 3600 });
      const moved = await turn({ freshNativeSessionId: other, resume: recorded });
      assert.equal(moved.first.type, 'prepare_submission', JSON.stringify(moved.first));
      assert.equal(moved.first.nativeSessionId, native);
      assert.equal(moved.last.outcome.phase, 'completed');
      assert.deepEqual((await exposures()).at(-1).config, spare);
      assert.deepEqual((await pool(root, 'report')).recentTransitions.map(({ origin, target }) => [origin, target]),
        [['ai001', 'ai002']]);

      // DMK v4 gives one name and its binding another schema: both are served, and nothing else is.
      await rm(bindingFile);
      await writeFile(bindingFile, JSON.stringify({ schema: 'dmk.deep-recall.binding/v1',
        being_ref: body.beingRef, body_ref: 'body-dmk' }), { mode: 0o600 });
      for (const [names, phase] of [[['dmk_recall'], 'completed'], [['hmk_recall'], 'not_submitted'],
        [['dmk_recall', 'another'], 'not_submitted']]) {
        await writeFile(recall, JSON.stringify(names));
        const served = await turn({ freshNativeSessionId: randomUUID(), resume: null });
        assert.equal((served.last ?? served.first).outcome.phase, phase, JSON.stringify([names, served]));
      }

      // The current command is not an earlier one, and earlier commands need a DMK selection.
      const checked = async () => {
        const check = spawn(process.execPath, [executable, '--check-profile', selection], { stdio: 'ignore' });
        return (await once(check, 'close'))[0];
      };
      await profile({ sharedDmk: { command: current, bindingFile, bodyRef: 'body-dmk' }, dmkResumeCommands: [before] });
      assert.equal(await checked(), 0);
      await profile({ sharedDmk: { command: current, bindingFile, bodyRef: 'body-dmk' }, dmkResumeCommands: [current] });
      assert.notEqual(await checked(), 0);
      await profile({ dmkResumeCommands: [before] });
      assert.notEqual(await checked(), 0);
      await profile({ sharedDmk: { command: current, bindingFile, bodyRef: 'body-dmk' }, dmkResumeBindings: [bindingFile] });
      assert.notEqual(await checked(), 0);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
