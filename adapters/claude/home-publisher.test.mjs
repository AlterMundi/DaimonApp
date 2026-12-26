import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { homePublisherRegistration } from '../home/registration.mjs';

// One synthetic native turn per case through the real per-topic registration:
// the fixture SDK starts the registered stdio command, lists its tools and
// calls read against a synthetic Gateway publisher route.
const executable = fileURLToPath(new URL('gateway-worker.mjs', import.meta.url));
const publisherScript = fileURLToPath(new URL('../home/home_publisher_mcp.py', import.meta.url));
const correlation = {
  schema: 'daimon-gateway.claude-turn/v2',
  inputId: '0b8f6d1e-3c8e-4c55-9d43-0c3a5a2e7f11',
  sessionId: '5e2f0a3b-7d1c-4f2e-8a6b-1c9d3e4f5a6b',
};
const freshSessionId = 'a3c1e2f4-5b6d-4e7f-8a9b-0c1d2e3f4a5b';
const priorSessionId = 'f1e2d3c4-b5a6-4978-8695-a4b3c2d1e0f9';
const token = 'HomePublisher ' + 'S'.repeat(43);
const topicIdentity = 'a'.repeat(24);

test('the Home publisher registers only for a granted paired topic and keeps the session scope',
  { timeout: 60_000 }, async () => {
    const root = await mkdtemp(join(tmpdir(), 'gateway-home-publisher-'));
    const sdk = join(root, 'fixture.mjs');
    const cli = join(root, 'claude-fixture');
    const selection = join(root, 'profile.json');
    const record = join(root, 'record.json');
    const apiKeyFile = join(root, 'provider.key');
    const grants = join(root, 'grants');
    const workspace = join(root, 'workspace');
    const fixtureKey = 'sk-ant-api03-fixture-not-a-provider-credential';
    const requests = [];
    const gateway = createServer((request, response) => {
      requests.push({ method: request.method, url: request.url, authorization: request.headers.authorization });
      const granted = request.url === '/api/gateway/v1/topics/' + topicIdentity + '/home';
      response.writeHead(granted ? 200 : 403, { 'content-type': 'application/json' });
      response.end(JSON.stringify(granted ? { topic: topicIdentity, home: { revision: 'r1', data: {} } }
        : { reason: 'wrong_topic' }));
    });
    gateway.listen(0, '127.0.0.1');
    await once(gateway, 'listening');
    const base = 'http://127.0.0.1:' + gateway.address().port;
    try {
      await mkdir(grants, { mode: 0o700 });
      await mkdir(workspace);
      await writeFile(apiKeyFile, fixtureKey + '\n', { mode: 0o600 });
      await writeFile(cli, '#!' + process.execPath + '\n'
        + "if (process.argv.slice(2).join(' ') !== 'auth status') process.exit(2);\n"
        + "console.log(JSON.stringify({ loggedIn: true, authMethod: 'api_key', apiProvider: 'firstParty', apiKeySource: 'ANTHROPIC_API_KEY' }));\n",
      { mode: 0o700 });
      await writeFile(sdk, 'const record = ' + JSON.stringify(record) + ';\n' + String.raw`
        import { spawn } from 'node:child_process';
        import { createInterface } from 'node:readline';
        import { writeFile } from 'node:fs/promises';
        export const tool = name => ({ name });
        export const createSdkMcpServer = description => description;
        // Start the registered stdio server exactly as configured.
        async function stdio(server, calls) {
          const child = spawn(server.command, server.args, { stdio: ['pipe', 'pipe', 'ignore'] });
          const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
          const results = [];
          try {
            for (const [id, method, params] of calls) {
              child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
              results.push(JSON.parse((await lines.next()).value).result);
            }
          } finally {
            child.kill();
          }
          return results;
        }
        export function query({ prompt, options }) {
          let observed;
          const publisher = options.mcpServers.home_publisher;
          return {
            async initializationResult() { return { claude_code_version: 'fixture-version', account: {} }; },
            async supportedCommands() { return []; },
            async mcpServerStatus() {
              if (publisher && !observed) {
                observed = await stdio(publisher, [
                  [1, 'initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'fixture', version: '1' } }],
                  [2, 'tools/list', {}],
                  [3, 'tools/call', { name: 'read', arguments: {} }],
                ]);
              }
              return [{ name: 'matrix', source: 'sdk', status: 'connected', tools: options.mcpServers.matrix.tools },
                ...(publisher ? [{ name: 'home_publisher', source: 'dynamic', status: 'connected',
                  tools: observed[1].tools.map(({ name }) => ({ name })) }] : [])];
            },
            async *[Symbol.asyncIterator]() {
              for await (const request of prompt) {
                await writeFile(record, JSON.stringify({ options: { mcpServers: options.mcpServers,
                  allowedTools: options.allowedTools, env: options.env, resume: options.resume ?? null,
                  maxTurns: options.maxTurns }, observed: observed ?? null }));
                yield { type: 'result', subtype: 'success', is_error: false,
                  session_id: request.session_id, result: 'Fixture reply.' };
              }
            },
            close() {},
          };
        }
      `);
      const body = { beingRef: 'being-test', embodimentId: 'body-test',
        incarnationId: 'incarnation-test', manifestHash: 'manifest-test' };
      const status = { schema: 'dm.runtime.status/v1', integrity: 'ok', manifest_hash: body.manifestHash,
        being_ref: body.beingRef, local_origin: { embodiment_id: body.embodimentId, incarnation_id: body.incarnationId } };
      const profile = {
        sdk, cwd: root, home: root, configurationDirectory: root, binary: cli, apiKeyFile, maxBudgetUsd: 0.10,
        cliVersion: 'fixture-version', model: 'fixture-model', hostTools: ['Read'],
        matrixStatusCommand: [process.execPath, '-e', 'console.log(process.argv[1])', JSON.stringify(status), '--'],
        body,
      };
      const homePublisher = { command: ['/usr/bin/python3', '-I', publisherScript], base, grants };
      // With no end it stands until it is revoked.
      const credential = expires => JSON.stringify({
        schema: 'daimon.home-topic-publisher/v1', topic: topicIdentity, authorization: token, expires,
        grant_id: 'b'.repeat(64) });
      const grant = join(grants, '63.json');

      async function turn({ owner = profile, topicId = '63', humanOriginal = true, resume = null, raceBeforeDecision }) {
        await writeFile(selection, JSON.stringify(owner), { mode: 0o600 });
        await rm(record, { force: true });
        const worker = spawn(process.execPath, [executable, '--profile', selection, '--topic-models-v1'], {
          env: { HOME: root }, stdio: ['pipe', 'pipe', 'ignore'] });
        const exited = once(worker, 'close');
        const lines = createInterface({ input: worker.stdout })[Symbol.asyncIterator]();
        try {
          worker.stdin.write(JSON.stringify({ ...correlation, type: 'start', freshNativeSessionId: freshSessionId,
            resume, humanOriginal, text: 'Synthetic Home publisher turn.', body,
            ...(humanOriginal ? { workspace, topicId } : {}) }) + '\n');
          const first = await lines.next();
          if (first.done) return { exit: (await exited)[0] };
          const prepare = JSON.parse(first.value);
          assert.equal(prepare.type, 'prepare_submission', JSON.stringify(prepare));
          await raceBeforeDecision?.();
          worker.stdin.write(JSON.stringify({ ...correlation, type: 'submission_decision', committed: true }) + '\n');
          const outcome = JSON.parse((await lines.next()).value).outcome;
          const recorded = await readFile(record, 'utf8').then(JSON.parse, () => undefined);
          return { prepare, outcome, recorded, exit: (await exited)[0] };
        } finally {
          worker.kill();
          await exited;
        }
      }
      const publisherTools = recorded => recorded.options.allowedTools.filter(name => name.startsWith('mcp__home_publisher__'));

      // No selection: the reference scope and catalog.
      const baseline = await turn({});
      assert.equal(baseline.outcome.phase, 'completed');
      assert.equal(baseline.recorded.options.mcpServers.home_publisher, undefined);
      const scope = baseline.prepare.sessionScope;
      assert.match(scope, /^[a-f0-9]{64}$/);

      // Selected for the being, no grant for this topic: no tool, same scope.
      const granted = { ...profile, homePublisher };
      const absent = await turn({ owner: granted });
      assert.equal(absent.prepare.sessionScope, scope);
      assert.equal(absent.recorded.options.mcpServers.home_publisher, undefined);
      assert.deepEqual(publisherTools(absent.recorded), []);

      // Granted topic: the tool registers and the native session scope is unchanged.
      await writeFile(grant, credential(), { mode: 0o600 });
      const served = await turn({ owner: granted });
      assert.equal(served.outcome.phase, 'completed');
      assert.equal(served.prepare.sessionScope, scope);
      assert.equal(served.prepare.nativeSessionId, freshSessionId);
      const server = served.recorded.options.mcpServers.home_publisher;
      assert.deepEqual(server, { type: 'stdio', command: '/usr/bin/env', alwaysLoad: true, args: ['-i',
        'PATH=/usr/bin:/bin', 'HOME=' + root, ...homePublisher.command, '--base', base, '--credential', grant] });
      assert.deepEqual(publisherTools(served.recorded).sort(),
        ['mcp__home_publisher__publish', 'mcp__home_publisher__read', 'mcp__home_publisher__set-visibility']);
      assert.equal(served.recorded.options.maxTurns, 6);
      assert.deepEqual(served.recorded.observed[1].tools.map(({ name }) => name), ['read', 'publish', 'set-visibility']);
      assert.equal(served.recorded.observed[2].isError, undefined);
      assert.equal(JSON.parse(served.recorded.observed[2].content[0].text).topic, topicIdentity);
      // The worker-visible configuration names the credential path, never a bearer.
      assert.ok(!JSON.stringify(served.recorded.options).includes(token.split(' ')[1]));
      assert.ok(!JSON.stringify(served.recorded.observed).includes(token.split(' ')[1]));
      assert.deepEqual(requests.at(-1), { method: 'GET', url: '/api/gateway/v1/topics/' + topicIdentity + '/home',
        authorization: token });

      // A session recorded before the grant keeps resuming with the tool added.
      const resumed = await turn({ owner: granted, resume: { sessionId: priorSessionId, scope } });
      assert.equal(resumed.outcome.phase, 'completed');
      assert.equal(resumed.prepare.nativeSessionId, priorSessionId);
      assert.equal(resumed.prepare.sessionScope, scope);
      assert.equal(resumed.recorded.options.resume, priorSessionId);
      assert.ok(resumed.recorded.options.mcpServers.home_publisher);
      // Removing the selection again resumes the same session without the tool.
      const removed = await turn({ resume: { sessionId: priorSessionId, scope } });
      assert.equal(removed.prepare.nativeSessionId, priorSessionId);
      assert.equal(removed.recorded.options.mcpServers.home_publisher, undefined);

      // Same host, another topic: that topic has no grant, so no tool.
      const other = await turn({ owner: granted, topicId: '64' });
      assert.equal(other.prepare.sessionScope, scope);
      assert.equal(other.recorded.options.mcpServers.home_publisher, undefined);

      // A turn without the paired human's topic selection gets no tool.
      const routed = await turn({ owner: granted, humanOriginal: false });
      assert.equal(routed.recorded.options.mcpServers.home_publisher, undefined);

      // A stale (expired) or broadly readable grant registers nothing.
      await writeFile(grant, credential(Math.floor(Date.now() / 1000) - 1));
      assert.equal((await turn({ owner: granted })).recorded.options.mcpServers.home_publisher, undefined);
      await writeFile(grant, credential());
      await import('node:fs/promises').then(fs => fs.chmod(grant, 0o644));
      assert.equal((await turn({ owner: granted })).recorded.options.mcpServers.home_publisher, undefined);
      await import('node:fs/promises').then(fs => fs.chmod(grant, 0o600));

      // A grant revoked between preparation and the decision sends nothing.
      const revoked = await turn({ owner: granted, raceBeforeDecision: () => rm(grant) });
      assert.equal(revoked.outcome.phase, 'not_submitted');
      assert.equal(revoked.recorded, undefined);

      // A malformed selection is refused before any session work.
      const invalid = await turn({ owner: { ...profile, homePublisher: { ...homePublisher, base: 'http://example.test' } } });
      assert.equal(invalid.exit, 1);
      assert.equal(invalid.prepare, undefined);

      // The registration names the receiving publisher route for that topic only.
      await writeFile(grant, credential(), { mode: 0o600 });
      const direct = await homePublisherRegistration(homePublisher, '63', root);
      assert.equal(direct.server.args.at(-1), grant);
      assert.equal(await homePublisherRegistration(homePublisher, '64', root), undefined);
      assert.equal(await homePublisherRegistration(undefined, '63', root), undefined);
      assert.equal(await homePublisherRegistration(homePublisher, undefined, root), undefined);
    } finally {
      await new Promise(resolve => gateway.close(resolve));
      await rm(root, { recursive: true, force: true });
    }
  });
