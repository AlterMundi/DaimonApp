import assert from 'node:assert/strict';
import { mkdtemp, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { planRefGuard } from './plan-ref-guard.mjs';

const call = (hooks, tool_input, tool_name = 'Agent') =>
  hooks.PreToolUse[0].hooks[0]({ hook_event_name: 'PreToolUse', tool_name, tool_input });
const decision = out => out.hookSpecificOutput?.permissionDecision;

test('a launch without Plan-Ref is denied with the fix; exempt and other tools pass', async () => {
  const hooks = planRefGuard();
  assert.equal(hooks.PreToolUse[0].matcher, 'Agent|Task|Workflow');
  const out = await call(hooks, { prompt: 'Fix it' });
  assert.equal(decision(out), 'deny');
  assert.match(out.hookSpecificOutput.permissionDecisionReason, /Plan-Ref: <item>/);
  assert.deepEqual(await call(hooks, { prompt: 'Plan-Ref: cg-841fa0af\nFix it' }), {});
  assert.deepEqual(await call(hooks, { prompt: 'look', subagent_type: 'Explore' }), {});
  assert.deepEqual(await call(hooks, { command: 'ls' }, 'Bash'), {});
  assert.equal(decision(await call(hooks, { prompt: 'Plan-Ref: soon' })), 'deny');
});

test('the record check names the reason and a broken record allows with a trace', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'plan-ref-'));
  try {
    const fake = join(dir, 'fake.mjs');
    await writeFile(fake, "const c={'cg-00000000':0,'cg-33333333':3,'cg-44444444':4,'cg-55555555':5};"
      + 'process.exit(c[process.argv[3]] ?? 2);');
    const events = [];
    const hooks = planRefGuard({ workRecord: { root: '/record', command: [process.execPath, fake] }, record: e => events.push(e) });
    assert.deepEqual(await call(hooks, { prompt: 'Plan-Ref: cg-00000000' }), {});
    assert.match((await call(hooks, { prompt: 'Plan-Ref: cg-33333333' })).hookSpecificOutput.permissionDecisionReason, /closed/);
    assert.match((await call(hooks, { prompt: 'Plan-Ref: cg-44444444' })).hookSpecificOutput.permissionDecisionReason, /conflict/);
    assert.match((await call(hooks, { prompt: 'Plan-Ref: cg-12345678' })).hookSpecificOutput.permissionDecisionReason, /not in the work record/);
    assert.deepEqual(await call(hooks, { prompt: 'Plan-Ref: cg-55555555' }), {});
    assert.equal(events.at(-1).reason, 'plan_ref_guard_error');
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
