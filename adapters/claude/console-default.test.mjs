import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { defaultConsoleProfile, defaultConsoleSelection, validConsoleDefault } from './console-default.mjs';

const body = { beingRef: 'dm:being:v1:fixture' };
const template = {
  binary: '/usr/bin/true', home: '/home/fixture', model: 'claude-fixture', effort: 'medium',
  subscriptionEmail: 'owner@example.test', accountPoolFile: '/home/fixture/pool.json', body,
  forward: { gateway: '/usr/bin/true', config: '-', chat: 'stale', thread: 'stale' },
};

async function fixture(selected = template) {
  const root = await mkdtemp(join(tmpdir(), 'claude-console-default-'));
  const consoleDir = join(root, 'config');
  await mkdir(consoleDir, { mode: 0o700 });
  const templatePath = join(root, 'template.json');
  await writeFile(templatePath, JSON.stringify(selected), { mode: 0o600 });
  const workspace = join(root, 'topics', 'New Topic--160773344-470001');
  await mkdir(workspace, { recursive: true });
  return {
    root, workspace, topics: join(consoleDir, 'topics.json'),
    owner: { cwd: root, consoleDefault: { template: templatePath } },
    start: (topicId, extra = {}) => ({ topicId, workspace, freshNativeSessionId: 'x', resume: null, ...extra }),
  };
}

test('a new Claude topic is selected once for a Code Mode console with the workspace lease', async () => {
  const fx = await fixture();
  try {
    const path = await defaultConsoleSelection(fx.owner, fx.start('91'), fx.topics);
    assert.equal(path, join(fx.root, 'config', 'default-91.json'));
    const profile = JSON.parse(await readFile(path, 'utf8'));
    assert.equal(profile.topicId, '91');
    assert.equal(profile.workspace, fx.workspace);
    assert.equal(profile.codeMode, true);
    assert.equal(profile.workspaceLease, true);
    assert.equal(profile.accountPoolFile, template.accountPoolFile);
    // The forwarder targets this topic's own Telegram thread, never the template's.
    assert.deepEqual(profile.forward, { gateway: '/usr/bin/true', config: '-', chat: '160773344', thread: '470001' });
    assert.deepEqual(JSON.parse(await readFile(fx.topics, 'utf8')), { 91: path });
    for (const file of [path, fx.topics]) assert.equal((await stat(file)).mode & 0o777, 0o600);
    // Once selected, the owner's selection names it and the default stays out.
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('91'), fx.topics), undefined);
  } finally {
    await rm(fx.root, { recursive: true, force: true });
  }
});

test('existing sessions, opted-out topics and owners without a template stay on the SDK worker', async () => {
  const fx = await fixture();
  try {
    const prior = { sessionId: '7da8a4c1-f56b-43f8-ba35-e9d6fa710e64', scope: 'a'.repeat(64) };
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('92', { resume: prior }), fx.topics), undefined);
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('92', { resumeAlternates: [prior] }), fx.topics),
      undefined);
    assert.equal(await defaultConsoleSelection({ cwd: fx.root }, fx.start('92'), fx.topics), undefined);
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('t92'), fx.topics), undefined);
    await writeFile(fx.topics, JSON.stringify({ 93: false, 63: '/owner/refactor.json' }), { mode: 0o600 });
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('93'), fx.topics), undefined);
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('63'), fx.topics), undefined);
    // Nothing was selected for any of them; other selections are kept.
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('94'), fx.topics),
      join(fx.root, 'config', 'default-94.json'));
    assert.deepEqual(Object.keys(JSON.parse(await readFile(fx.topics, 'utf8'))).sort(), ['63', '93', '94']);
  } finally {
    await rm(fx.root, { recursive: true, force: true });
  }
});

test('a turn without the topic workspace never writes a console profile in a shared folder', async () => {
  // The owner profile's directory and a template workspace are shared
  // folders. A new topic's console runs only in its own Gateway workspace.
  const fx = await fixture({ ...template, workspace: '/srv/shared-checkout' });
  try {
    const { workspace: _, ...noWorkspace } = fx.start('99');
    assert.equal(await defaultConsoleSelection(fx.owner, noWorkspace, fx.topics), undefined);
    assert.equal(await defaultConsoleSelection(fx.owner, fx.start('99', { workspace: 'relative/dir' }), fx.topics),
      undefined);
    await assert.rejects(stat(fx.topics), { code: 'ENOENT' });
    await assert.rejects(stat(join(fx.root, 'config', 'default-99.json')), { code: 'ENOENT' });
    assert.throws(() => defaultConsoleProfile(template, { topicId: '99' }), /requires the topic workspace/);
    // The next turn that names the workspace selects it, there and only there.
    const path = await defaultConsoleSelection(fx.owner, fx.start('99'), fx.topics);
    const profile = JSON.parse(await readFile(path, 'utf8'));
    assert.equal(profile.workspace, fx.workspace);
    assert.notEqual(profile.workspace, fx.owner.cwd);
  } finally {
    await rm(fx.root, { recursive: true, force: true });
  }
});

test('a template can opt out of Code Mode or the lease, and concurrent topics keep both selections', async () => {
  const fx = await fixture({ ...template, codeMode: false, workspaceLease: false });
  try {
    const [first, second] = await Promise.all([
      defaultConsoleSelection(fx.owner, fx.start('95'), fx.topics),
      defaultConsoleSelection(fx.owner, fx.start('96'), fx.topics),
    ]);
    const profile = JSON.parse(await readFile(first, 'utf8'));
    assert.equal(profile.codeMode, false);
    assert.equal(profile.workspaceLease, false);
    assert.deepEqual(JSON.parse(await readFile(fx.topics, 'utf8')), { 95: first, 96: second });
  } finally {
    await rm(fx.root, { recursive: true, force: true });
  }
});

test('the template and owner selection are validated', async () => {
  assert.equal(validConsoleDefault({ template: '/abs/template.json' }), true);
  for (const value of [null, [], {}, { template: 'relative.json' }, { template: '/a', extra: 1 }]) {
    assert.equal(validConsoleDefault(value), false);
  }
  assert.throws(() => defaultConsoleProfile({ ...template, topicId: '1' }, { topicId: '2' }), /Invalid console template/);
  // Without a topic folder there is no thread to forward to.
  const plain = defaultConsoleProfile(template, { topicId: '2', workspace: '/srv/checkout' });
  assert.equal(Object.hasOwn(plain, 'forward'), false);
  const fx = await fixture();
  try {
    // A different hand-written profile under the default name is never replaced.
    await writeFile(join(fx.root, 'config', 'default-97.json'), '{}', { mode: 0o600 });
    await assert.rejects(defaultConsoleSelection(fx.owner, fx.start('97'), fx.topics), /different default console/);
    await assert.rejects(defaultConsoleSelection(fx.owner, fx.start('98', { workspace: join(fx.root, 'missing') }),
      fx.topics));
  } finally {
    await rm(fx.root, { recursive: true, force: true });
  }
});
