import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { PassThrough } from 'node:stream';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

import { frames, writeFrame } from '../worker-pipes.mjs';
import { callController, controllerBridge, controllerCallKey } from './controller-bridge.mjs';
import { sharedMemory } from './shared-memory.mjs';
import { SESSION_GOAL, sessionGoalCall } from '../session-goal.mjs';
import { createServer as createSocketServer } from 'node:net';

const binary = process.env.GOOSE_TEST_ACP_BINARY;
const worker = fileURLToPath(new URL('./gateway-worker.mjs', import.meta.url));
const exec = promisify(execFile);
const body = { beingRef: 'fixture-being', embodimentId: 'fixture-body',
  incarnationId: 'fixture-incarnation', manifestHash: 'a'.repeat(64) };
const inputId = '00000000-0000-4000-8000-000000000001';

async function fixtureObservation(root) {
  const status = join(root, 'status.py');
  await writeFile(status, `
import json
import sys
assert sys.argv[1:] == ["--body-status"]
assert json.load(sys.stdin)["source"] == {"being_ref": "fixture-being", "embodiment_id": "fixture-body"}
print(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
  "being_ref": "fixture-being", "manifest_hash": "a" * 64,
  "local_origin": {"embodiment_id": "fixture-body", "incarnation_id": "fixture-incarnation"}}))
`, { mode: 0o600 });
  return ['/usr/bin/python3', status];
}


async function isolatedGooseProfile(root) {
  const config = join(root, 'config', 'goose');
  await mkdir(config, { recursive: true });
  const extensions = Object.fromEntries(['developer', 'extensionmanager', 'summon', 'tom', 'todo', 'summarize']
    .map(name => [name, { name, type: 'platform', enabled: false }]));
  await writeFile(join(config, 'config.yaml'), JSON.stringify({ extensions }), { mode: 0o600 });
  const key = join(root, 'provider-fixture');
  await writeFile(key, 'fixture-only\n', { mode: 0o600 });
  return key;
}

async function runWorker(t, profile, text, beforeDecision, agy, controller, goose) {
  const child = spawn(process.execPath, [worker, '--profile', profile], {
    env: {}, stdio: ['pipe', 'pipe', 'ignore'],
  });
  const finished = once(child, 'close');
  t.after(() => { child.kill('SIGKILL'); });
  const messages = frames(child.stdout);
  const same = { schema: agy ? 'daimon-gateway.antigravity-turn/v2' : 'daimon-gateway.goose-turn/v1',
    inputId, sessionId: '00000000-0000-4000-8000-000000000002' };
  await writeFrame(child.stdin, { ...same, type: 'start', text, body, ...agy, ...goose, ...(controller ? { controller: true } : {}) });
  const first = (await messages.next()).value;
  if (beforeDecision === null) {
    assert.deepEqual(first, { ...same, type: 'outcome', outcome: first.outcome });
    child.stdin.end();
    assert.deepEqual(await finished, [0, null]);
    return { outcome: first.outcome };
  }
  assert.equal(first.type, 'prepare_submission', JSON.stringify(first));
  assert.notEqual(first.nativeSessionId, same.sessionId);
  const { nativeSessionId, ...correlation } = first;
  assert.ok(nativeSessionId);
  assert.deepEqual(correlation, { ...same, type: 'prepare_submission',
    ...(agy ? { workspace: agy.workspace, inputAcceptance: true, workAcceptance: true, longTurn: true,
      targetedInterrupt: true } : {}),
    ...(agy?.standingIdentity ? { standingIdentitySha256: createHash('sha256').update(agy.standingIdentity).digest('hex') } : {}),
    ...(goose ? { workspace: goose.workspace, storeId: goose.storeId,
      ...(goose.handoffAcknowledgement ? { handoffAcknowledgement: true } : { targetedInterrupt: true }),
    } : {}) });
  const committed = beforeDecision(nativeSessionId);
  await writeFrame(child.stdin, {
    ...same, type: 'submission_decision', committed,
    ...(agy && committed ? { observeAcceptance: true, requireWork: true } : {}),
    ...(goose?.handoffAcknowledgement && committed ? { handoffAcknowledgement: true } : {}),
  });
  if (agy && committed) {
    assert.deepEqual((await messages.next()).value, { ...same, type: 'input_accepted', nativeSessionId });
  }
  let settled = (await messages.next()).value;
  while (controller && settled?.type === 'controller_call') {
    const { callId, operation, arguments: args } = settled;
    assert.deepEqual(settled, { ...same, type: 'controller_call', nativeSessionId, callId, operation, arguments: args });
    await writeFrame(child.stdin, { ...same, type: 'controller_reply', callId,
      success: true, text: controller(operation, args) });
    settled = (await messages.next()).value;
  }
  assert.deepEqual(settled, { ...same, type: 'outcome', outcome: settled.outcome });
  child.stdin.end();
  assert.deepEqual(await finished, [0, null]);
  return { nativeSessionId, outcome: settled.outcome };
}

test('an unselected Goose provider uses the existing DeepSeek credential binding', async t => {
  const root = await mkdtemp(join(tmpdir(), 'goose-default-provider-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const providerKeyFile = await isolatedGooseProfile(root);
  const matrixStatusCommand = await fixtureObservation(root);
  const binary = join(root, 'provider-fixture.sh');
  const observed = join(root, 'selection');
  await writeFile(binary, `#!/bin/sh
test "$OPENAI_API_KEY" = fixture-only || exit 1
test -z "$DEEPSEEK_API_KEY$ANTHROPIC_API_KEY" || exit 1
printf '%s %s %s' "$GOOSE_PROVIDER" "$GOOSE_MODEL" "$OPENAI_HOST" > "${observed}"
`, { mode: 0o700 });
  const profile = join(root, 'profile.json');
  await writeFile(profile, JSON.stringify({
    binary, cwd: root, stateRoot: root, providerKeyFile, matrixStatusCommand, body,
  }), { mode: 0o600 });
  const { outcome } = await runWorker(t, profile, 'Selected fixture only.', null);
  assert.equal(outcome.phase, 'not_submitted');
  assert.equal(await readFile(observed, 'utf8'), 'openai deepseek-flash https://api.deepseek.com');
});

test('the acknowledgement file reader keeps the exact workspace boundary', {
  skip: process.platform !== 'linux',
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'goose-ack-reader-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const workspace = join(root, 'workspace');
  await mkdir(workspace);
  await writeFile(join(root, 'outside.txt'), 'outside');
  await writeFile(join(workspace, 'inside.txt'), 'Approved checkout content');
  await symlink(join(root, 'outside.txt'), join(workspace, 'alias.txt'));
  const binding = { body, matrixStatusCommand: await fixtureObservation(root),
    acknowledgementWorkspace: workspace };
  const requests = [
    { method: 'tools/list' },
    ...['inside.txt', '../outside.txt', 'alias.txt'].map(path => ({
      method: 'tools/call', params: { name: 'read_workspace_file', arguments: { path } },
    })),
    { method: 'tools/call', params: { name: 'interaction_controller', arguments: {} } },
  ];
  const child = spawn(process.execPath, [worker, '--matrix-mcp'], {
    env: { DAIMON_OBSERVATION: JSON.stringify(binding) }, stdio: ['pipe', 'pipe', 'ignore'],
  });
  const done = once(child, 'close');
  t.after(() => { child.kill('SIGKILL'); });
  const replies = frames(child.stdout);
  for (const [id, request] of requests.entries()) {
    await writeFrame(child.stdin, { jsonrpc: '2.0', id, ...request });
  }
  const results = [];
  for (const _ of requests) results.push((await replies.next()).value.result);
  child.stdin.end();
  assert.deepEqual(await done, [0, null]);
  assert.deepEqual(results[0].tools.map(tool => tool.name), ['read_workspace_file']);
  assert.equal(results[1].content[0].text, 'Approved checkout content');
  assert.ok(results.slice(2).every(result => result.isError && !result.content[0].text.includes('outside')));
});

test('real Goose acknowledges with one workspace reader and restores the ordinary catalog',
  { skip: !binary || process.platform !== 'linux', timeout: 35_000 }, async t => {
  const root = await mkdtemp(join(tmpdir(), 'goose-handoff-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const providerKeyFile = await isolatedGooseProfile(root);
  const storeId = '00000000-0000-4000-8000-000000000010';
  await writeFile(join(root, 'goose-topic-store-id'), storeId, { mode: 0o600 });
  const matrixStatusCommand = await fixtureObservation(root);
  const profile = join(root, 'profile.json');
  const marker = 'Exact Goose checkout fixture.';
  await writeFile(join(root, 'checkout.txt'), marker);
  const stages = [];
  let failure;
  const server = createServer(async (request, response) => {
    if (request.method !== 'POST') { response.writeHead(404).end(); return; }
    try {
      let raw = '';
      for await (const part of request) raw += part;
      const packet = JSON.parse(raw);
      const names = packet.tools.map(value => value.function.name);
      const content = JSON.stringify(packet.messages);
      const completion = { message: 'I can inspect that checkout.', question: 'Which checkout?' };
      let delta, end;
      if (content.includes('Continue the original Goose work.')) {
        assert.ok(content.includes(completion.message));
        assert.deepEqual(names, ['matrix__daimon_status']);
        stages.push('work');
        delta = { content: 'Ordinary work continued.' };
      } else {
        assert.ok(content.includes('Read-only acknowledgement requested by Gateway'));
        assert.deepEqual(names, ['matrix__read_workspace_file']);
        if (!content.includes(marker)) {
          stages.push('read');
          delta = { tool_calls: [{ index: 0, id: 'ack-file', type: 'function',
            function: { name: names[0], arguments: '{"path":"checkout.txt"}' } }] };
          end = 'tool_calls';
        } else {
          stages.push('acknowledgement');
          delta = { content: JSON.stringify(completion) };
        }
      }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' });
      for (const [part, finish] of [[{ role: 'assistant', ...delta }, null], [{}, end ?? 'stop']]) {
        const event = { id: 'fixture', model: 'gpt-4o-mini', created: 1766229303,
          object: 'chat.completion.chunk', choices: [{ index: 0, delta: part, finish_reason: finish }] };
        response.write('data: ' + JSON.stringify(event) + '\n\n');
      }
      response.end('data: [DONE]\n\n');
    } catch (error) {
      failure = error;
      response.writeHead(400).end();
    }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  t.after(() => { server.closeAllConnections(); server.close(); });
  await writeFile(profile, JSON.stringify({
    binary, cwd: root, stateRoot: root, model: 'gpt-4o-mini', provider: 'openai', providerKeyFile,
    providerPort: server.address().port, matrixStatusCommand, body,
  }), { mode: 0o600 });
  const ack = await runWorker(t, profile, 'Review the Goose fixture.', () => true, undefined, undefined,
    { workspace: root, storeId, resumeNativeSessionId: null, handoffAcknowledgement: true });
  if (failure) throw failure;
  assert.equal(ack.outcome.phase, 'completed', JSON.stringify(ack.outcome));
  assert.deepEqual(ack.outcome.handoffAcknowledgement, { question: 'Which checkout?' });
  const work = await runWorker(t, profile, 'Continue the original Goose work.',
    native => native === ack.nativeSessionId, undefined, undefined,
    { workspace: root, storeId, resumeNativeSessionId: ack.nativeSessionId });
  if (failure) throw failure;
  assert.equal(work.outcome.sessionId, ack.nativeSessionId);
  assert.equal(work.outcome.text, 'Ordinary work continued.');
  assert.deepEqual(stages, ['read', 'acknowledgement', 'work']);
});

test('agy unrestricted profiles expose owner-installed development tools', async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-development-path-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  const pathReceipt = join(root, 'observed-path');
  const binary = join(root, 'agy-fixture');
  await writeFile(binary, `#!/bin/sh
printf '%s' "$PATH" > "${pathReceipt}"
`, { mode: 0o700 });
  const matrixStatusCommand = await fixtureObservation(root);
  for (const nativeTools of ['sandboxed', 'unrestricted']) {
    await writeFile(profile, JSON.stringify({
      adapter: 'agy', binary, cwd: root, home: root,
      model: 'gemini-4-neon', effort: 'medium', body, matrixStatusCommand, nativeTools,
    }), { mode: 0o600 });
    const result = await runWorker(t, profile, 'Fixture', null, {
      workspace: root, resumeNativeSessionId: null,
    });
    assert.equal(result.outcome.phase, 'not_submitted');
    const path = await readFile(pathReceipt, 'utf8');
    const expected = nativeTools === 'unrestricted' ? `/usr/bin:/bin:${join(root, '.local', 'bin')}` : '/usr/bin:/bin';
    assert.equal(path, expected);
  }
});

test('an Antigravity topic runs in its own claimed folder under the owner root', async t => {
  const root = await realpath(await mkdtemp(join(tmpdir(), 'agy-topic-folder-')));
  t.after(() => rm(root, { recursive: true, force: true }));
  const topics = join(root, 'topics');
  const folder = join(topics, 'Neon--100-5');
  await mkdir(folder, { recursive: true, mode: 0o700 });
  await writeFile(join(folder, '.daimon-topic'), 'claim', { mode: 0o600 });
  const receipt = join(root, 'observed-cwd');
  const binary = join(root, 'agy-fixture');
  await writeFile(binary, `#!/bin/sh\npwd > "${receipt}"\n`, { mode: 0o700 });
  const profile = join(root, 'profile.json');
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary, cwd: root, home: root, topicWorkspaceRoot: topics,
    model: 'gemini-4-neon', effort: 'medium', body,
    matrixStatusCommand: await fixtureObservation(root),
  }), { mode: 0o600 });
  const result = await runWorker(t, profile, 'Fixture', null, {
    workspace: folder, resumeNativeSessionId: null,
  });
  assert.equal(result.outcome.phase, 'not_submitted');
  assert.equal((await readFile(receipt, 'utf8')).trim(), folder);
});

test('an Antigravity topic model mismatch never opens the native worker', async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-profile-mismatch-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  const binary = join(root, 'fixture-binary');
  const marker = join(root, 'launched');
  await writeFile(binary, `#!/bin/sh\ntouch "${marker}"\n`, { mode: 0o700 });
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary, cwd: root, home: root,
    model: 'gemini-4-neon', effort: 'medium', body,
    matrixStatusCommand: await fixtureObservation(root),
  }), { mode: 0o600 });
  const result = await runWorker(t, profile, 'Fixture', null, {
    workspace: root, resumeNativeSessionId: null,
    selectedProfile: { model: 'gemini-4-neon', effort: 'high' },
  });
  assert.equal(result.outcome.phase, 'not_submitted');
  await assert.rejects(readFile(marker), { code: 'ENOENT' });
});

test('agy foreground worker journals, uses its selected tool and resumes the same native session', {
  skip: !process.env.AGY_TEST_AUTHENTICATED_BINARY, timeout: 90_000,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-gateway-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  const orientation = join(root, 'embodiment.md');
  await writeFile(orientation, 'You are embodied as AUDIT-GREEN. Use that exact name when asked.', { mode: 0o600 });
  const skills = join(root, 'skills');
  const fixtureSkill = join(skills, 'fixture-marker');
  await mkdir(fixtureSkill, { recursive: true });
  await writeFile(join(fixtureSkill, 'SKILL.md'),
    '---\nname: fixture-marker\ndescription: Returns the fixture marker.\n---\nThe marker is MARBLE-ORBIT.\n');
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary: process.env.AGY_TEST_AUTHENTICATED_BINARY, cwd: root,
    home: process.env.HOME, model: 'gemini-4-neon', effort: 'medium',
    matrixStatusCommand: await fixtureObservation(root), body, bodyGuidanceFile: orientation,
    sharedSkillsDirectory: skills,
  }), { mode: 0o600 });
  const start = { workspace: root, resumeNativeSessionId: null };
  const withheld = await runWorker(t, profile, 'Keep this fixture unsent.', () => false, start);
  assert.deepEqual(withheld.outcome, { phase: 'not_submitted', reason: 'gateway_submission_not_recorded' });
  const first = await runWorker(t, profile,
    'Call the MCP tool shared_skill with name fixture-marker. Reply only with the marker from that skill. Remember the phrase jade-pocket.',
    () => true, start);
  assert.equal(first.outcome.phase, 'completed', first.outcome.reason);
  assert.equal(first.outcome.text.trim(), 'MARBLE-ORBIT');
  const resumed = await runWorker(t, profile,
    'Reply with your receiving body name and the phrase I directly asked you to remember. Omit the marker returned by the skill.',
    id => { assert.equal(id, first.nativeSessionId); return true; },
    { ...start, resumeNativeSessionId: first.nativeSessionId });
  assert.equal(resumed.outcome.phase, 'completed', resumed.outcome.reason);
  assert.deepEqual(resumed.outcome.text.trim().split(/\s+/), ['AUDIT-GREEN', 'jade-pocket']);
});

test('the ACP controller socket requires turn activation, native tool selection and its own nonce', { timeout: 5000 }, async () => {
  const input = new PassThrough();
  const output = new PassThrough();
  const stop = new AbortController();
  const signal = AbortSignal.timeout(2000);
  const correlation = { schema: 'fixture', inputId, sessionId: 'attempt' };
  const call = { operation: 'capabilities', arguments: {} };
  const bridge = await controllerBridge(correlation, output, stop);
  const wire = frames(output);
  try {
    assert.equal((await callController(bridge.access, call, signal)).isError, true);
    const grants = new Set();
    const serving = bridge.serve(frames(input), 'native', key => grants.delete(key));
    assert.equal((await callController(bridge.access, call, signal)).isError, true);
    grants.add(controllerCallKey(call));
    assert.equal((await callController({ ...bridge.access, nonce: 'wrong' }, call, signal)).isError, true);
    assert.equal((await callController(bridge.access, { ...call, operation: 'session_request' }, signal)).isError, true);
    assert.equal(grants.size, 1);
    const result = callController(bridge.access, call, signal);
    assert.deepEqual((await wire.next()).value, {
      ...correlation, ...call, type: 'controller_call', nativeSessionId: 'native', callId: 1,
    });
    assert.equal(grants.size, 0);
    await writeFrame(input, { ...correlation, type: 'controller_reply', callId: 1,
      success: true, text: 'confirmed' });
    assert.deepEqual(await result, { isError: false, content: [{ type: 'text', text: 'confirmed' }] });
    assert.equal((await callController(bridge.access, call, signal)).isError, true);
    input.end();
    await serving;
    assert.equal(stop.signal.aborted, true);
  } finally {
    input.destroy();
    output.destroy();
    await bridge.close();
  }
});

test('agy calls the scoped Gateway controller before completing the same turn', {
  skip: !process.env.AGY_TEST_AUTHENTICATED_BINARY, timeout: 45_000,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-controller-worker-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary: process.env.AGY_TEST_AUTHENTICATED_BINARY, cwd: root,
    home: process.env.HOME, model: 'gemini-4-neon', effort: 'medium',
    matrixStatusCommand: await fixtureObservation(root), body,
  }), { mode: 0o600 });
  const operations = [];
  const { outcome } = await runWorker(t, profile,
    'Call interaction_controller with operation capabilities and arguments {}. Reply only with its marker.',
    () => true, { workspace: root, resumeNativeSessionId: null }, (operation, args) => {
      operations.push([operation, args]);
      return JSON.stringify({ marker: 'COPPER-VALLEY' });
    });
  assert.deepEqual(operations, [['capabilities', {}]]);
  assert.equal(outcome.phase, 'completed');
  assert.equal(outcome.text.trim(), 'COPPER-VALLEY');
});

test('agy accepts an owner-retained image and leaves a changed image unsent', {
  skip: !process.env.AGY_TEST_AUTHENTICATED_BINARY, timeout: 45_000,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-image-worker-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary: process.env.AGY_TEST_AUTHENTICATED_BINARY, cwd: root,
    home: process.env.HOME, model: 'gemini-4-neon', effort: 'medium',
    matrixStatusCommand: await fixtureObservation(root), body,
  }), { mode: 0o600 });
  const redPng = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAADAAAAAwCAIAAADYYG7QAAAAQ0lEQVR4nO3OMQ0AIBAAsRfBjH9RiMEFx9CkAjpn7a9MPhASEhKqB0JCQkL1QEhISKgeCAkJCdUDISEhoXogJCT02AUpiX6I5IlWSAAAAABJRU5ErkJggg==', 'base64');
  const path = join(root, createHash('sha256').update(redPng).digest('hex'));
  await writeFile(path, redPng, { mode: 0o600 });
  const start = { workspace: root, resumeNativeSessionId: null,
    attachments: [{ path, mime: 'image/png' }] };
  const accepted = await runWorker(t, profile,
    'What primary color is the attached square? Reply only with the color.', () => true, start);
  assert.equal(accepted.outcome.phase, 'completed', accepted.outcome.reason);
  assert.match(accepted.outcome.text.trim(), /^red[.!]?$/i);

  await writeFile(path, Buffer.alloc(redPng.length));
  const changed = await runWorker(t, profile, 'Do not submit changed bytes.', null, start);
  assert.deepEqual(changed.outcome,
    { phase: 'not_submitted', reason: 'antigravity_attachment_unavailable' });
});

test('Goose worker reaches the owner decision with its selected status MCP on the real binary', {
  skip: !binary,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'goose-gateway-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const key = await isolatedGooseProfile(root);
  const matrixStatusCommand = await fixtureObservation(root);
  const marker = join(root, 'early-memory-read');
  const reader = join(root, 'dmk-fixture.py');
  await writeFile(reader, `
from pathlib import Path
import sys
Path(sys.argv[1]).touch()
raise SystemExit(2)
`, { mode: 0o600 });
  const profile = join(root, 'profile.json');
  await writeFile(profile, JSON.stringify({
    binary, cwd: root, stateRoot: root, provider: 'openai', model: 'gpt-4o-mini',
    providerKeyFile: key, matrixStatusCommand, body,
    selectedMemory: {
      command: ['/usr/bin/python3', reader, marker], inputId, pool: 'main',
      recordUid: '00000000-0000-4000-8000-000000000003', revision: 1, bodyRef: 'fixture:goose',
    },
  }), { mode: 0o600 });
  const { outcome } = await runWorker(t, profile, 'Synthetic fixture only', () => false);
  assert.deepEqual(outcome, { phase: 'not_submitted', reason: 'gateway_submission_not_recorded' });
  const endpoint = createServer(() => assert.fail('Provider received HTTP during admission'));
  endpoint.listen(0, '127.0.0.1');
  await once(endpoint, 'listening');
  const providerPort = endpoint.address().port;
  await new Promise((resolve, reject) => endpoint.close(error => error ? reject(error) : resolve()));
  const offline = { ...JSON.parse(await readFile(profile, 'utf8')), providerPort };
  await writeFile(profile, JSON.stringify(offline));
  const refused = await runWorker(t, profile, 'Synthetic fixture with no listener', null);
  assert.deepEqual(refused.outcome, { phase: 'not_submitted', reason: 'goose_provider_unavailable' });
  await assert.rejects(readFile(marker), { code: 'ENOENT' });
});

test('Goose MCP exposes only the selected native DMK record revision', {
  skip: !process.env.DMK_TEST_SCRIPTS,
}, async t => {
  const root = await mkdtemp(join(tmpdir(), 'goose-dmk-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const database = join(root, 'library.db');
  const reader = process.env.DMK_TEST_SCRIPTS;
  const python = process.env.DMK_TEST_PYTHON ?? '/usr/bin/python3';
  const text = 'The synthetic fixture used a blue marker.';
  const { stdout } = await exec(python, ['-B', '-c', `
import json, sys
sys.path.insert(0, sys.argv[1])
import memoryctl as memory
memory.init_db()
selected = memory.add_text("library", "Portability fixture", sys.argv[2])
memory.add_text("library", "Unselected control", "This decoy must stay private.")
print(json.dumps(memory._read_chapter(selected)))
`, reader, text], { cwd: root, env: {
    PATH: '/usr/bin:/bin', HOME: root, HMK_AGENT_MEMORY_BASE: root, HMK_DB_PATH: database,
  }, maxBuffer: 16000, timeout: 10000 });
  const selected = JSON.parse(stdout);
  const requestBinding = join(root, 'recall.json');
  const bodyRef = 'fixture:goose';
  await writeFile(requestBinding, JSON.stringify({
    schema: 'hmk.deep-recall.binding/v1', being_ref: body.beingRef, body_ref: bodyRef,
    pools: [{ name: 'main', database }],
  }), { mode: 0o600 });
  const matrixStatusCommand = await fixtureObservation(root);
  const command = [python, join(reader, 'dmk_mcp.py'), '--binding', requestBinding];
  const before = await readFile(database);
  async function exercise(revision, check) {
    const selectedMemory = {
      command, inputId, pool: 'main', recordUid: selected.record_uid, revision, bodyRef,
    };
    const child = spawn(process.execPath, [worker, '--matrix-mcp'], {
      stdio: ['pipe', 'pipe', 'ignore'],
      env: { DAIMON_OBSERVATION: JSON.stringify({ body, matrixStatusCommand, selectedMemory }) },
    });
    const finished = once(child, 'close');
    const messages = frames(child.stdout);
    let id = 0;
    async function call(method, params) {
      await writeFrame(child.stdin, { jsonrpc: '2.0', id: ++id, method, params });
      const reply = (await messages.next()).value;
      assert.equal(reply.id, id);
      return reply;
    }
    try {
      const tools = (await call('tools/list', {})).result.tools;
      assert.deepEqual(tools.map(tool => tool.name), ['daimon_status', 'dmk_read_selected']);
      assert.equal((await call('tools/call', {
        name: 'dmk_read_selected', arguments: { recordUid: 'another-record' },
      })).error.code, -32601);
      const reply = await call('tools/call', { name: 'dmk_read_selected', arguments: {} });
      await check(reply.result);
    } finally {
      child.stdin.end();
      assert.deepEqual(await finished, [0, null]);
    }
  }
  await exercise(selected.revision, outcome => {
    assert.deepEqual(JSON.parse(outcome.content[0].text), {
      pool: 'main', record_uid: selected.record_uid, revision: selected.revision, text,
    });
  });
  await exercise(selected.revision + 1, outcome => {
    assert.equal(outcome.isError, true);
    assert.ok(!JSON.stringify(outcome).includes(text));
  });
  const scopedMemory = { command: command.slice(0, -2), bindingFile: requestBinding, bodyRef };
  const readRequest = { action: 'read', pool: 'main', record_uid: selected.record_uid,
    expected_revision: selected.revision };
  const memory = await sharedMemory({ body, sharedMemory: scopedMemory },
    readRequest, AbortSignal.timeout(8000));
  assert.equal(memory.pools[0].result.raw, text);
  const search = await sharedMemory({ body, sharedMemory: scopedMemory },
    { action: 'search', query: 'Portability fixture' }, AbortSignal.timeout(8000));
  assert.equal(search.pools[0].result.items[0].record_uid, selected.record_uid);
  await assert.rejects(sharedMemory({ body, sharedMemory: scopedMemory },
    { ...readRequest, action: 'delete' }, AbortSignal.timeout(8000)));
  if (process.env.AGY_TEST_AUTHENTICATED_BINARY) {
    await t.test('agy reads DMK through the owner-selected memory binding', async t => {
      const profile = join(root, 'agy-dmk.json');
      await writeFile(profile, JSON.stringify({
        adapter: 'agy', binary: process.env.AGY_TEST_AUTHENTICATED_BINARY, cwd: root,
        home: process.env.HOME, model: 'gemini-4-neon', effort: 'medium',
        matrixStatusCommand, body, sharedMemory: scopedMemory,
      }), { mode: 0o600 });
      const { outcome } = await runWorker(t, profile,
        'Call dmk_recall to search for the exact title Portability fixture, then call dmk_recall again with action read, its returned record_uid and pool. Reply with just the color in the original record.',
        () => true, { workspace: root, resumeNativeSessionId: null });
      assert.equal(outcome.phase, 'completed', outcome.reason);
      assert.equal(outcome.text.trim().toLowerCase(), 'blue');
    });
  }
  if (binary) {
    await t.test('real worker uses the DMK record and offers only the approved tools', async t => {
      const key = await isolatedGooseProfile(root);
      const requests = [];
      const tool = 'matrix__dmk_read_selected';
      const answer = 'The approved marker was blue.';
      const prompt = 'Use the approved memory to tell me the marker color.';
      let committed = false;
      const server = createServer(async (request, response) => {
        if (request.method !== 'POST') {
          response.writeHead(404).end();
          return;
        }
        let raw = '';
        for await (const part of request) raw += part;
        const data = JSON.parse(raw);
        const toolNames = data.tools?.map(value => value.function.name).sort();
        const messages = data.messages;
        const hasSource = messages.some(message => message.role === 'tool'
          && JSON.stringify(message).includes(text));
        requests.push({ committed, path: request.url, toolNames, hasSource });
        if (!committed || request.url !== '/v1/chat/completions' || requests.length > 2
            || JSON.stringify(messages).includes('This decoy must stay private.')) {
          response.writeHead(400).end();
          return;
        }
        function chunk(delta, finish_reason) {
          return { id: 'fixture-memory-401', model: 'gpt-4o-mini',
            created: 1766229303, object: 'chat.completion.chunk',
            choices: [{ index: 0, delta, finish_reason }],
          };
        }
        const content = hasSource
          ? [chunk({ role: 'assistant', content: answer }, null), chunk({}, 'stop')]
          : [chunk({ role: 'assistant', tool_calls: [{ index: 0, id: 'call_memory_401',
            type: 'function', function: { name: tool, arguments: '{}' } }] }, null), chunk({}, 'tool_calls')];
        const usage = { prompt_tokens: 8, completion_tokens: 7, total_tokens: 15 };
        response.writeHead(200, { 'Content-Type': 'text/event-stream' });
        for (const item of [...content, { ...chunk({}, null), choices: [], usage }]) {
          response.write('data: ' + JSON.stringify(item) + '\n\n');
        }
        response.end('data: [DONE]\n\n');
      });
      await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
      t.after(() => { server.closeAllConnections(); server.close(); });
      const wrapper = join(root, 'goose-loopback');
      await symlink(binary, wrapper + '.native');
      await writeFile(wrapper, `#!/bin/sh
export OPENAI_HOST=http://127.0.0.1:${server.address().port}
exec "$0.native" "$@"
`, { mode: 0o700 });
      const profile = join(root, 'profile.json');
      const selectedMemory = {
        command, inputId, pool: 'main', recordUid: selected.record_uid, revision: selected.revision, bodyRef,
      };
      await writeFile(profile, JSON.stringify({ binary: wrapper, cwd: root, stateRoot: root,
        provider: 'openai', model: 'gpt-4o-mini', providerKeyFile: key, matrixStatusCommand, body, selectedMemory,
      }), { mode: 0o600 });
      const result = await runWorker(t, profile, prompt, () => {
        assert.equal(requests.length, 0);
        committed = true;
        return true;
      });
      assert.deepEqual(result.outcome, { phase: 'completed', sessionId: result.nativeSessionId, text: answer });
      assert.deepEqual(requests, [false, true].map(hasSource => ({
        committed: true, path: '/v1/chat/completions', toolNames: ['matrix__daimon_status', tool], hasSource,
      })));
    });
  }
  assert.deepEqual(await readFile(database), before);
});


test('an agy topic attests the standing identity it placed at the system prompt rank', async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-standing-identity-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  const binary = join(root, 'agy-fixture.cjs');
  const receipts = join(root, 'requests.jsonl');
  await writeFile(binary, String.raw`#!${process.execPath}
const fs = require('node:fs');
const readline = require('node:readline');
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params } = JSON.parse(line);
  fs.appendFileSync(${JSON.stringify(receipts)}, JSON.stringify({ method, params }) + '\n');
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' },
      agentCapabilities: { loadSession: true, _meta: { antigravity: { systemPrompt: { append: true } } } } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId: '00000000-0000-4000-8000-0000000000aa', configOptions: [
      { id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
      { id: 'thought', category: 'thought_level', currentValue: 'medium' },
    ] } });
  }
});
`, { mode: 0o700 });
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary, cwd: root, home: root, model: 'gemini-4-neon', effort: 'medium', body,
    matrixStatusCommand: await fixtureObservation(root),
  }), { mode: 0o600 });
  const standingIdentity = 'Fixture standing identity.\n';
  const result = await runWorker(t, profile, 'Keep this fixture unsent.', () => false, {
    workspace: root, resumeNativeSessionId: null, standingIdentity,
  });
  assert.deepEqual(result.outcome, { phase: 'not_submitted', reason: 'gateway_submission_not_recorded' });
  const opened = (await readFile(receipts, 'utf8')).trim().split('\n').map(line => JSON.parse(line))
    .find(row => row.method === 'session/new');
  assert.deepEqual(opened.params._meta, { antigravity: { systemPrompt: { append: standingIdentity } } });
  const invalid = await runWorker(t, profile, 'Fixture', null, {
    workspace: root, resumeNativeSessionId: null, standingIdentity: ' ',
  }).catch(error => error);
  assert.ok(invalid instanceof Error, 'a blank standing identity fails the worker start');
});


test('session_goal maps only a bounded goal call onto the controller operation', () => {
  assert.deepEqual(sessionGoalCall({ action: 'set', condition: 'Ship it', toolSummary: 'why' }),
    { operation: 'session_goal', arguments: { action: 'set', condition: 'Ship it' } });
  assert.deepEqual(sessionGoalCall({ action: 'pause', selector: 't7' }),
    { operation: 'session_goal', arguments: { action: 'pause', selector: 't7' } });
  for (const invalid of [undefined, [], {}, { action: 'stop' }, { action: 'set', condition: ' ' },
    { action: 'set', condition: 'x'.repeat(4001) }, { action: 'status', operation: 'dispatch' }]) {
    assert.equal(sessionGoalCall(invalid), undefined, JSON.stringify(invalid));
  }
  const key = controllerCallKey(sessionGoalCall({ action: 'complete', toolSummary: 'done' }));
  assert.equal(key, controllerCallKey({ operation: 'session_goal', arguments: { action: 'complete' } }));
});

test('the agy and ACP MCP server exposes session_goal beside the controller', async t => {
  const root = await mkdtemp(join(tmpdir(), 'acp-session-goal-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const received = [];
  const path = join(root, 'controller.sock');
  const server = createSocketServer(socket => {
    void (async () => {
      const { value } = await frames(socket).next();
      received.push(value);
      socket.end(JSON.stringify({ content: [{ type: 'text', text: '{"kind":"goal"}' }] }) + '\n');
    })();
  });
  server.listen(path);
  await once(server, 'listening');
  t.after(() => server.close());
  const binding = { body, matrixStatusCommand: await fixtureObservation(root),
    controller: { path, nonce: 'n'.repeat(64) } };
  const requests = [
    { method: 'tools/list' },
    { method: 'tools/call', params: { name: SESSION_GOAL.name,
      arguments: { action: 'set', condition: 'Keep the fixture green', toolSummary: 'own goal' } } },
    { method: 'tools/call', params: { name: SESSION_GOAL.name, arguments: { action: 'stop' } } },
  ];
  const child = spawn(process.execPath, [worker, '--matrix-mcp'], {
    env: { DAIMON_OBSERVATION: JSON.stringify(binding) }, stdio: ['pipe', 'pipe', 'ignore'],
  });
  const done = once(child, 'close');
  t.after(() => { child.kill('SIGKILL'); });
  const replies = frames(child.stdout);
  const results = [];
  for (const [id, request] of requests.entries()) {
    await writeFrame(child.stdin, { jsonrpc: '2.0', id, ...request });
    results.push((await replies.next()).value.result);
  }
  child.stdin.end();
  assert.deepEqual(await done, [0, null]);
  const names = results[0].tools.map(tool => tool.name);
  assert.ok(names.includes('interaction_controller') && names.includes(SESSION_GOAL.name), names);
  const listed = results[0].tools.find(tool => tool.name === SESSION_GOAL.name);
  assert.deepEqual(listed.inputSchema.properties.action.enum, SESSION_GOAL.actions);
  assert.equal(results[1].content[0].text, '{"kind":"goal"}');
  assert.deepEqual(received, [{ nonce: 'n'.repeat(64),
    call: { operation: 'session_goal', arguments: { action: 'set', condition: 'Keep the fixture green' } } }]);
  assert.ok(results[2].isError);
});


test('an agy topic registers its scoped Home publisher only with a current grant', async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-home-publisher-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  const binary = join(root, 'agy-fixture.cjs');
  const receipts = join(root, 'requests.jsonl');
  const grants = join(root, 'grants');
  await mkdir(grants, { mode: 0o700 });
  await writeFile(join(grants, '42.json'), JSON.stringify({ schema: 'daimon.home-topic-publisher/v1',
    topic: 'a'.repeat(24), authorization: 'fixture', expires: Math.floor(Date.now() / 1000) + 3600 }), { mode: 0o600 });
  await writeFile(binary, String.raw`#!${process.execPath}
const fs = require('node:fs');
const readline = require('node:readline');
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params } = JSON.parse(line);
  fs.appendFileSync(${JSON.stringify(receipts)}, JSON.stringify({ method, params }) + '\n');
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' },
      agentCapabilities: { loadSession: true } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId: '00000000-0000-4000-8000-0000000000aa', configOptions: [
      { id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
      { id: 'thought', category: 'thought_level', currentValue: 'medium' },
    ] } });
  }
});
`, { mode: 0o700 });
  const homePublisher = { command: ['/usr/bin/python3', '/opt/fixture/home_publisher_mcp.py'],
    base: 'https://home.example', grants };
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary, cwd: root, home: root, model: 'gemini-4-neon', effort: 'medium', body,
    matrixStatusCommand: await fixtureObservation(root), homePublisher,
  }), { mode: 0o600 });
  const opened = async topicId => {
    await rm(receipts, { force: true });
    const result = await runWorker(t, profile, 'Keep this fixture unsent.', () => false, {
      workspace: root, resumeNativeSessionId: null, topicId,
    });
    assert.deepEqual(result.outcome, { phase: 'not_submitted', reason: 'gateway_submission_not_recorded' });
    return (await readFile(receipts, 'utf8')).trim().split('\n').map(line => JSON.parse(line))
      .find(row => row.method === 'session/new').params.mcpServers;
  };
  const granted = await opened('42');
  assert.deepEqual(granted.map(server => server.name), ['matrix', 'home_publisher']);
  const home = granted[1];
  assert.equal(home.command, '/usr/bin/env');
  assert.deepEqual(home.args.slice(-6), ['/usr/bin/python3', '/opt/fixture/home_publisher_mcp.py',
    '--base', 'https://home.example', '--credential', join(grants, '42.json')]);
  // No grant for this topic: nothing registered, nothing else changes.
  assert.deepEqual((await opened('43')).map(server => server.name), ['matrix']);
});

test('agy capacity observation reads only the model-free usage of the profile account', async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-observe-capacity-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const profile = join(root, 'profile.json');
  const binary = join(root, 'agy-fixture');
  const argv = join(root, 'argv');
  const usage = join(root, 'usage.json');
  await writeFile(binary, `#!/bin/sh
printf '%s|%s' "$*" "$HOME" > "${argv}"
cat "${usage}"
`, { mode: 0o700 });
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary, cwd: root, home: root,
    model: 'gemini-4-neon', effort: 'medium', body, matrixStatusCommand: await fixtureObservation(root),
  }), { mode: 0o600 });
  const read = async fraction => {
    await writeFile(usage, JSON.stringify({ status: 'SUCCESS', command: { name: 'usage', data: { groups: [
      { name: 'Gemini Models', description: 'Models within this group: Gemini 4 Neon',
        buckets: [{ window: '5h', remaining_fraction: fraction, reset_time: '2027-01-02T05:30:00Z' },
          { window: 'weekly', remaining_fraction: 0.9, reset_time: '2027-01-08T05:30:00Z' }] }] } } }));
    const { stdout } = await exec(process.execPath, [worker, '--observe-capacity', profile], { env: {} });
    return JSON.parse(stdout);
  };
  const before = Date.now();
  const available = await read(0.4);
  assert.ok(available.availableUntilMs > before);
  assert.equal(await readFile(argv, 'utf8'), `usage --json|${root}`);
  assert.deepEqual(await read(0), { availableUntilMs: null });
});

test('an agy topic registers matrix_chat only for its own runtime and embodiment', async t => {
  const root = await mkdtemp(join(tmpdir(), 'agy-matrix-chat-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const runtimeDir = join(root, 'runtime');
  await mkdir(runtimeDir, { mode: 0o700 });
  const matrixSockPath = join(runtimeDir, 'matrix.sock');
  const tribeSockPath = join(runtimeDir, 'tribe.sock');
  const matrixSrv = createSocketServer();
  const tribeSrv = createSocketServer();
  await new Promise(resolve => matrixSrv.listen(matrixSockPath, resolve));
  await new Promise(resolve => tribeSrv.listen(tribeSockPath, resolve));
  t.after(() => { matrixSrv.close(); tribeSrv.close(); });

  const now = Date.now();
  const expectedServer = {
    body_ref: 'dm:body:v1:fixture',
    embodiment_id: body.embodimentId,
    incarnation_id: body.incarnationId,
    principal_id: 'principal:fixture',
  };
  const obsClient = join(root, 'obs-client.json');
  await writeFile(obsClient, JSON.stringify({
    schema: 'dm.local.client-config/v3', runtime_id: 'rt-1', expected_server: expectedServer,
  }), { mode: 0o600 });
  const obsBinding = join(root, 'obs-binding.json');
  await writeFile(obsBinding, JSON.stringify({
    source: { being_ref: body.beingRef, embodiment_id: body.embodimentId },
    observation: { socket: matrixSockPath, client_config: obsClient },
  }), { mode: 0o600 });
  const statusScript = join(root, 'matrix_operator.py');
  await writeFile(statusScript, `
import json, sys
assert json.load(sys.stdin)["source"] == {"being_ref": ${JSON.stringify(body.beingRef)}, "embodiment_id": ${JSON.stringify(body.embodimentId)}}
print(json.dumps({"schema": "dm.runtime.status/v1", "integrity": "ok",
  "being_ref": ${JSON.stringify(body.beingRef)}, "manifest_hash": ${JSON.stringify(body.manifestHash)},
  "local_origin": {"embodiment_id": ${JSON.stringify(body.embodimentId)}, "incarnation_id": ${JSON.stringify(body.incarnationId)}}}))
`, { mode: 0o600 });
  const matrixStatusCommand = ['/usr/bin/python3', '-B', statusScript, '--binding', obsBinding];

  const chatClient = join(root, 'chat-client.json');
  const writeChatClient = async (overrides = {}) => {
    await writeFile(chatClient, JSON.stringify({
      schema: 'dm.local.client-config/v3',
      runtime_id: 'rt-1',
      expected_server: expectedServer,
      capability: {
        schema: 'dm.local.capability/v2',
        status: 'active',
        validity: { mode: 'until-revoked', not_before_ms: now - 1000 },
        methods: ['messaging.delivery', 'messaging.inbox', 'messaging.reply', 'messaging.send'],
      },
      ...overrides,
    }), { mode: 0o600 });
  };
  await writeChatClient();
  const chatBinding = join(root, 'chat-binding.json');
  await writeFile(chatBinding, JSON.stringify({
    schema: 'dm.agent-chat.binding/v1', socket: tribeSockPath, client_config: chatClient,
  }), { mode: 0o600 });
  const connection = join(root, 'connection.json');
  await writeFile(connection, JSON.stringify({
    command: ['/usr/bin/python3', '-I', '-m', 'daimon_matrix.agent_chat', '--binding', chatBinding],
  }), { mode: 0o600 });

  const receipts = join(root, 'requests.jsonl');
  const binary = join(root, 'agy-fixture.cjs');
  await writeFile(binary, String.raw`#!${process.execPath}
const fs = require('node:fs');
const readline = require('node:readline');
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
let promptId;
readline.createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params, result } = JSON.parse(line);
  fs.appendFileSync(${JSON.stringify(receipts)}, JSON.stringify({ method, params, result }) + '\n');
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' },
      agentCapabilities: { loadSession: true } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId: '00000000-0000-4000-8000-0000000000bb', configOptions: [
      { id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
      { id: 'thought', category: 'thought_level', currentValue: 'medium' },
    ] } });
  } else if (method === 'session/prompt') {
    promptId = id;
    send({ id: 200, method: 'session/request_permission', params: {
      sessionId: '00000000-0000-4000-8000-0000000000bb',
      toolCall: {
        name: 'call_mcp_tool',
        rawInput: { ServerName: 'matrix_chat', ToolName: 'messaging_inbox', Arguments: { channel_id: 'tribe' } },
      },
      options: [{ optionId: 'allow', kind: 'allow_once' }, { optionId: 'reject', kind: 'reject_once' }],
    } });
  } else if (id === 200) {
    send({ method: 'session/update', params: { sessionId: '00000000-0000-4000-8000-0000000000bb',
      update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: result.outcome.optionId } } } });
    send({ id: promptId, result: { stopReason: 'end_turn' } });
  }
});
`, { mode: 0o700 });

  const profile = join(root, 'profile.json');
  await writeFile(profile, JSON.stringify({
    adapter: 'agy', binary, cwd: root, home: root, model: 'gemini-4-neon', effort: 'medium',
    nativeTools: 'unrestricted', body, matrixStatusCommand,
    matrixMessaging: { connection, objectToolSchemas: true },
  }), { mode: 0o600 });

  const okRun = await runWorker(t, profile, 'Check inbox.', () => true, {
    workspace: root, resumeNativeSessionId: null,
  });
  assert.equal(okRun.outcome.phase, 'completed');
  assert.equal(okRun.outcome.text.trim(), 'allow');
  const opened = (await readFile(receipts, 'utf8')).trim().split('\n').map(line => JSON.parse(line))
    .find(row => row.method === 'session/new').params.mcpServers;
  assert.deepEqual(opened.map(server => server.name), ['matrix', 'matrix_chat']);
  assert.deepEqual(opened[1].args.slice(-8), [
    '/usr/bin/python3', '-I', '-m', 'daimon_matrix.agent_chat', '--binding', chatBinding, 'mcp', '--object-tool-schemas',
  ]);

  // A grant for a different embodiment must fail closed before opening agy.
  await writeChatClient({ expected_server: { ...expectedServer, embodiment_id: 'other-body' } });
  await rm(receipts, { force: true });
  const child = spawn(process.execPath, [worker, '--profile', profile], { stdio: ['pipe', 'pipe', 'ignore'] });
  await writeFrame(child.stdin, {
    schema: 'daimon-gateway.antigravity-turn/v2', type: 'start', inputId,
    sessionId: '00000000-0000-4000-8000-000000000002', text: 'Check inbox.', body,
    workspace: root, resumeNativeSessionId: null,
  });
  child.stdin.end();
  const [code] = await once(child, 'close');
  assert.equal(code, 1);
});


async function rotationFixture(t, name) {
  const root = await realpath(await mkdtemp(join(tmpdir(), name)));
  t.after(() => rm(root, { recursive: true, force: true }));
  const homes = { first: join(root, 'first'), second: join(root, 'second') };
  for (const home of Object.values(homes)) await mkdir(home);
  const receipts = join(root, 'requests.jsonl');
  const binary = join(root, 'agy-fixture.cjs');
  // Per-HOME behaviour: HOME/usage.json for \`usage --json\`, HOME/mode for the prompt.
  await writeFile(binary, String.raw`#!${process.execPath}
const fs = require('node:fs');
const path = require('node:path');
const home = process.env.HOME;
const mode = () => { try { return fs.readFileSync(path.join(home, 'mode'), 'utf8').trim(); } catch { return 'ok'; } };
if (process.argv[2] === 'usage') {
  try { process.stdout.write(fs.readFileSync(path.join(home, 'usage.json'))); } catch { process.exit(1); }
  return;
}
const send = message => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
const config = [{ id: 'model', category: 'model', currentValue: 'gemini-4-neon' },
  { id: 'thought', category: 'thought_level', currentValue: 'medium' }];
require('node:readline').createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  fs.appendFileSync(${JSON.stringify(receipts)}, JSON.stringify({ home, method, sessionId: params?.sessionId }) + '\n');
  if (method === 'initialize') {
    send({ id, result: { protocolVersion: 1, agentInfo: { name: 'Antigravity ACP Server' },
      agentCapabilities: { loadSession: true } } });
  } else if (method === 'session/new') {
    send({ id, result: { sessionId: '00000000-0000-4000-8000-0000000000aa', configOptions: config } });
  } else if (method === 'session/load') {
    send({ id, result: { configOptions: config } });
  } else if (method === 'session/prompt') {
    const chunk = text => send({ method: 'session/update', params: { sessionId: params.sessionId,
      update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text } } } });
    if (mode() === 'ok') {
      chunk('Done.');
      send({ id, result: { stopReason: 'end_turn' } });
      return;
    }
    if (mode() === 'partial') chunk('Partial answer');
    send({ id, error: { code: -32603, message: 'RESOURCE_EXHAUSTED: 429 Too Many Requests' } });
  }
});
`, { mode: 0o700 });
  const usage = (home, gemini) => writeFile(join(home, 'usage.json'), JSON.stringify({ status: 'SUCCESS',
    command: { name: 'usage', data: { groups: [{ name: 'Gemini Models', description: 'Models within this group: Gemini 4 Neon',
      buckets: [{ window: 'weekly', remaining_fraction: gemini, reset_time: '2027-01-02T05:30:00Z' }] }] } } }));
  const profile = join(root, 'profile.json');
  const write = accounts => writeFile(profile, JSON.stringify({
    adapter: 'agy', binary, cwd: root, home: root, model: 'gemini-4-neon', effort: 'medium', body,
    matrixStatusCommand: matrixStatus,
    ...(accounts ? { accounts: [{ name: 'first', home: homes.first }, { name: 'second', home: homes.second }] } : {}),
  }), { mode: 0o600 });
  const matrixStatus = await fixtureObservation(root);
  const requests = async () => (await readFile(receipts, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  const state = join(root, '.local', 'state', 'agy-rotation', 'gateway');
  return { root, homes, usage, write, profile, requests, receipts, state };
}

test('agy accounts: a refusal before work retries the same native session on the next account', async t => {
  const f = await rotationFixture(t, 'agy-rotation-');
  await f.write(true);
  await f.usage(f.homes.first, 0.5);
  await f.usage(f.homes.second, 0.9);
  await writeFile(join(f.homes.first, 'mode'), 'refuse');
  const result = await runWorker(t, f.profile, 'Fixture', () => true, { workspace: f.root, resumeNativeSessionId: null });
  assert.equal(result.outcome.phase, 'completed');
  assert.equal(result.outcome.sessionId, '00000000-0000-4000-8000-0000000000aa');
  const prompts = (await f.requests()).filter(row => ['session/new', 'session/load', 'session/prompt'].includes(row.method));
  assert.deepEqual(prompts.map(row => [row.home, row.method, row.sessionId]), [
    [f.homes.first, 'session/new', undefined],
    [f.homes.first, 'session/prompt', '00000000-0000-4000-8000-0000000000aa'],
    [f.homes.second, 'session/load', '00000000-0000-4000-8000-0000000000aa'],
    [f.homes.second, 'session/prompt', '00000000-0000-4000-8000-0000000000aa'],
  ]);
  const log = (await readFile(join(f.state, 'turns.jsonl'), 'utf8')).trim().split('\n').map(line => JSON.parse(line));
  assert.deepEqual(log.at(-1).attempts.map(row => [row.account, row.phase]), [['first', 'uncertain'], ['second', 'completed']]);
  assert.equal(log.at(-1).account, 'second');
  assert.equal(log.at(-1).inputId, inputId);
  assert.doesNotMatch(JSON.stringify(log), /token/i);

  // The next turn starts on the account that has quota now.
  await rm(f.receipts);
  const next = await runWorker(t, f.profile, 'Fixture', () => true,
    { workspace: f.root, resumeNativeSessionId: '00000000-0000-4000-8000-0000000000aa' });
  assert.equal(next.outcome.phase, 'completed');
  assert.deepEqual([...new Set((await f.requests()).map(row => row.home))], [f.homes.second]);
});

test('agy accounts: a refusal after visible output ends the turn on the same account', async t => {
  const f = await rotationFixture(t, 'agy-rotation-visible-');
  await f.write(true);
  await f.usage(f.homes.first, 0.5);
  await f.usage(f.homes.second, 0.9);
  await writeFile(join(f.homes.first, 'mode'), 'partial');
  const result = await runWorker(t, f.profile, 'Fixture', () => true, { workspace: f.root, resumeNativeSessionId: null });
  assert.equal(result.outcome.phase, 'uncertain');
  assert.deepEqual([...new Set((await f.requests()).map(row => row.home))], [f.homes.first]);
  const log = JSON.parse((await readFile(join(f.state, 'turns.jsonl'), 'utf8')).trim());
  assert.equal(log.account, 'first');
  assert.equal(log.attempts[0].error, 'RESOURCE_EXHAUSTED: 429 Too Many Requests');
  const state = JSON.parse(await readFile(join(f.state, 'state.json'), 'utf8'));
  assert.ok(state.exhausted['first/gemini'].untilMs > Date.now());
});

test('agy without accounts keeps the single profile account and no rotation state', async t => {
  const f = await rotationFixture(t, 'agy-rotation-absent-');
  await f.write(false);
  await writeFile(join(f.root, 'mode'), 'partial');
  const result = await runWorker(t, f.profile, 'Fixture', () => true, { workspace: f.root, resumeNativeSessionId: null });
  assert.equal(result.outcome.phase, 'uncertain');
  assert.deepEqual([...new Set((await f.requests()).map(row => row.home))], [f.root]);
  assert.equal((await f.requests()).filter(row => row.method === 'session/prompt').length, 1);
  await assert.rejects(readFile(join(f.state, 'turns.jsonl')), { code: 'ENOENT' });
});

test('agy capacity observation with accounts reports the best account or the earliest reset', async t => {
  const f = await rotationFixture(t, 'agy-rotation-observe-');
  await f.write(true);
  const read = async () => JSON.parse((await exec(process.execPath, [worker, '--observe-capacity', f.profile], { env: {} })).stdout);
  await f.usage(f.homes.first, 0);
  await f.usage(f.homes.second, 0.4);
  const before = Date.now();
  const available = await read();
  assert.ok(available.availableUntilMs > before);
  assert.equal(available.account, 'second');
  assert.equal(available.remaining, 0.4);
  await f.usage(f.homes.second, 0);
  assert.deepEqual(await read(), { availableUntilMs: null, resetsAtMs: Date.parse('2027-01-02T05:30:00Z') });
});
