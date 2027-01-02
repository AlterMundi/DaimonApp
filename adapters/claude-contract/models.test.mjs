import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { access, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const run = promisify(execFile);
const executable = fileURLToPath(new URL('models.mjs', import.meta.url));

async function catalog(models) {
  const root = await mkdtemp(join(tmpdir(), 'claude-models-'));
  try {
    const sdk = join(root, 'sdk.mjs');
    const submitted = join(root, 'submitted');
    await writeFile(sdk, `
      import { writeFileSync } from 'node:fs';
      export function query({ prompt, options }) {
        (async () => { for await (const _ of prompt) writeFileSync(${JSON.stringify(submitted)}, 'x'); })();
        if (options.pathToClaudeCodeExecutable !== '/opt/claude') throw new Error('another Claude');
        return { async supportedModels() { return ${JSON.stringify(models)}; }, close() {} };
      }
    `);
    const { stdout } = await run(process.execPath,
      [executable, '--agent-sdk-module', sdk, '--claude-executable', '/opt/claude']);
    await assert.rejects(access(submitted));
    return JSON.parse(stdout);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('Claude\'s own model catalog is read without submitting a prompt', { timeout: 20_000 }, async () => {
  assert.deepEqual(await catalog([
    { value: 'opus', resolvedModel: 'claude-opus-5-5', displayName: 'Opus',
      supportedEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max', 'turbo'] },
    { value: 'claude-fable-5-2', displayName: 'Fable' },
    { value: 'bad model', displayName: 'x' },
    { value: 'opus', displayName: 'duplicate' },
  ]), [
    { value: 'opus', resolved: 'claude-opus-5-5', efforts: ['low', 'medium', 'high', 'xhigh', 'max'] },
    { value: 'claude-fable-5-2', efforts: [] },
  ]);
});

test('an empty catalog is a failure, not a list of nothing', { timeout: 20_000 }, async () => {
  await assert.rejects(catalog([]), /listed no model/);
});
