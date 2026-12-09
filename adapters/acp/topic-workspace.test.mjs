import assert from 'node:assert/strict';
import { chmod, mkdir, mkdtemp, realpath, rm, symlink, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { selectedWorkspace, validTopicWorkspaceRoot } from './topic-workspace.mjs';

async function claimedFolder(root, name, { marker = true, mode = 0o700 } = {}) {
  const folder = join(root, name);
  await mkdir(folder, { mode });
  await chmod(folder, mode);
  if (marker) await writeFile(join(folder, '.daimon-topic'), 'claim', { mode: 0o600 });
  return folder;
}

test('a worker runs in its fixed cwd or in one claimed folder under the owner root', async t => {
  const base = await realpath(await mkdtemp(join(tmpdir(), 'topic-workspace-')));
  t.after(() => rm(base, { recursive: true, force: true }));
  const cwd = join(base, 'fixed');
  const root = join(base, 'topics');
  await mkdir(cwd);
  await mkdir(root);
  const topic = await claimedFolder(root, 'Neon--100-5');
  const fixed = { cwd };
  const rooted = { cwd, topicWorkspaceRoot: root };

  assert.equal(await selectedWorkspace(fixed, cwd), cwd);
  assert.equal(await selectedWorkspace(rooted, cwd), cwd);
  // Without the owner root the worker keeps its fixed directory.
  assert.equal(await selectedWorkspace(fixed, topic), undefined);
  assert.equal(await selectedWorkspace(rooted, topic), topic);

  // Only a private, Gateway-claimed folder directly under the root.
  const unclaimed = await claimedFolder(root, 'Unclaimed--100-6', { marker: false });
  const shared = await claimedFolder(root, 'Shared--100-7', { mode: 0o755 });
  const nested = await claimedFolder(topic, 'nested');
  const alias = join(root, 'Alias--100-8');
  await symlink(topic, alias);
  for (const requested of [unclaimed, shared, nested, alias, root, join(root, 'Missing--100-9'),
    topic + '/', 'relative/path', undefined]) {
    assert.equal(await selectedWorkspace(rooted, requested), undefined, String(requested));
  }
  // A root that is not its canonical path selects nothing.
  await symlink(root, join(base, 'root-alias'));
  assert.equal(await selectedWorkspace({ cwd, topicWorkspaceRoot: join(base, 'root-alias') },
    join(base, 'root-alias', 'Neon--100-5')), undefined);
});

test('the optional owner root is an absolute path', () => {
  assert.equal(validTopicWorkspaceRoot({}), true);
  assert.equal(validTopicWorkspaceRoot({ topicWorkspaceRoot: '/srv/topics' }), true);
  for (const topicWorkspaceRoot of ['relative', '/', 7, null]) {
    assert.equal(validTopicWorkspaceRoot({ topicWorkspaceRoot }), false);
  }
});
