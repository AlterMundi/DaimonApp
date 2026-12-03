import assert from 'node:assert/strict';
import { link, mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { projectSlug, RelocationConflict, relocateTranscript } from './transcript-relocation.mjs';

const session = '7da8a4c1-f56b-43f8-ba35-e9d6fa710e64';

test('relocation moves the same transcript once and finishes an interrupted move', async () => {
  const config = await mkdtemp(join(tmpdir(), 'claude-relocation-'));
  try {
    const from = '/topics/shared checkout';
    const to = '/topics/Design--100-13/project';
    const oldProject = join(config, 'projects', projectSlug(from));
    const newProject = join(config, 'projects', projectSlug(to));
    assert.equal(await relocateTranscript(config, from, to, session), 'missing');
    await mkdir(join(oldProject, session, 'subagents'), { recursive: true });
    await writeFile(join(oldProject, session, 'subagents', 'agent.jsonl'), '{}\n');
    await writeFile(join(oldProject, session + '.jsonl'), '{"type":"user"}\n');
    const before = await stat(join(oldProject, session + '.jsonl'));

    assert.equal(await relocateTranscript(config, from, to, session), 'relocated');
    const after = await stat(join(newProject, session + '.jsonl'));
    assert.equal(after.ino, before.ino, 'the same transcript continues');
    assert.equal(await readFile(join(newProject, session + '.jsonl'), 'utf8'), '{"type":"user"}\n');
    assert.equal(await readFile(join(newProject, session, 'subagents', 'agent.jsonl'), 'utf8'), '{}\n');
    await assert.rejects(stat(join(oldProject, session + '.jsonl')), { code: 'ENOENT' });
    await assert.rejects(stat(join(oldProject, session)), { code: 'ENOENT' });
    assert.equal(await relocateTranscript(config, from, to, session), 'already');
    assert.equal(await relocateTranscript(config, to, to, session), 'unchanged');

    // A crash after linking leaves both names on one inode; a retry completes it.
    await link(join(newProject, session + '.jsonl'), join(oldProject, session + '.jsonl'));
    assert.equal(await relocateTranscript(config, from, to, session), 'relocated');
    await assert.rejects(stat(join(oldProject, session + '.jsonl')), { code: 'ENOENT' });

    // A different transcript under the same session in both places is never merged.
    await writeFile(join(oldProject, session + '.jsonl'), '{"type":"other"}\n');
    await assert.rejects(relocateTranscript(config, from, to, session), RelocationConflict);
    assert.equal(await readFile(join(oldProject, session + '.jsonl'), 'utf8'), '{"type":"other"}\n');
    assert.equal(await readFile(join(newProject, session + '.jsonl'), 'utf8'), '{"type":"user"}\n');
  } finally {
    await rm(config, { recursive: true, force: true });
  }
});
