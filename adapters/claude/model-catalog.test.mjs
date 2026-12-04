import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const run = promisify(execFile);
const executable = fileURLToPath(new URL('gateway-worker.mjs', import.meta.url));

test('the worker reports its harness model catalog without submitting a prompt', { timeout: 20_000 }, async () => {
  const root = await mkdtemp(join(tmpdir(), 'gateway-claude-models-'));
  try {
    const cli = join(root, 'claude-fixture');
    const sdk = join(root, 'sdk.mjs');
    const key = join(root, 'provider.key');
    const submitted = join(root, 'submitted');
    await writeFile(key, 'sk-ant-api03-fixture\n', { mode: 0o600 });
    await writeFile(cli, `#!${process.execPath}
console.log(JSON.stringify({ loggedIn: true, authMethod: 'api_key', apiProvider: 'firstParty', apiKeySource: 'ANTHROPIC_API_KEY' }));
`, { mode: 0o700 });
    await writeFile(sdk, `
      import { writeFileSync } from 'node:fs';
      export function query({ prompt }) {
        (async () => { for await (const _ of prompt) writeFileSync(${JSON.stringify(submitted)}, 'x'); })();
        return {
          async initializationResult() { return { claude_code_version: 'fixture-version' }; },
          async supportedModels() {
            return [
              { value: 'opus', resolvedModel: 'claude-opus-5-5', displayName: 'Opus',
                description: '', supportedEffortLevels: ['low', 'medium', 'high', 'xhigh', 'max', 'turbo'] },
              { value: 'claude-fable-5-2', displayName: 'Fable', description: '' },
              { value: 'bad model', displayName: 'x', description: '' },
              { value: 'opus', displayName: 'duplicate', description: '' },
            ];
          },
          close() {},
        };
      }
    `);
    const profile = join(root, 'profile.json');
    await writeFile(profile, JSON.stringify({
      sdk, binary: cli, cwd: root, home: root, configurationDirectory: root, apiKeyFile: key,
      cliVersion: 'fixture-version', model: 'opus',
      matrixStatusCommand: [process.execPath, '-e', ''],
      body: { beingRef: 'b', embodimentId: 'e', incarnationId: 'i', manifestHash: 'm' },
    }), { mode: 0o600 });
    const { stdout } = await run(process.execPath, [executable, '--observe-models', profile], { env: {} });
    assert.deepEqual(JSON.parse(stdout), [
      { value: 'opus', resolved: 'claude-opus-5-5', efforts: ['low', 'medium', 'high', 'xhigh', 'max'] },
      { value: 'claude-fable-5-2', efforts: [] },
    ]);
    await assert.rejects(run('test', ['-e', submitted]));
    // Declared flags only: an unknown worker flag is refused before any input.
    await assert.rejects(run(process.execPath, [executable, '--profile', profile, '--unknown-v1'], { env: {} }));
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
