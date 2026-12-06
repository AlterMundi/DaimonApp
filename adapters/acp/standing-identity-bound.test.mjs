import assert from 'node:assert/strict';
import { chmod, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { readBodyGuidance, readStandingIdentity } from './bounded-worker.mjs';

test('a standing identity longer than body guidance is accepted within its own bound', async () => {
  const root = await mkdtemp(join(tmpdir(), 'standing-identity-'));
  try {
    const path = join(root, 'IDENTITY.md');
    // The selected Qwen identity was 7959 bytes, above the 6 KiB guidance bound.
    await writeFile(path, '# I am a daimon\n' + 'x'.repeat(7940), { mode: 0o600 });
    await chmod(path, 0o600);
    await assert.rejects(readBodyGuidance(path));
    assert.match(await readStandingIdentity(path), /^# I am a daimon/);
    await writeFile(path, 'x'.repeat(33 * 1024), { mode: 0o600 });
    await assert.rejects(readStandingIdentity(path));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
