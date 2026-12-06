import assert from 'node:assert/strict';
import { test } from 'node:test';
import { WAIT_CAP_MS, blockingWait, waitGuard } from './wait-guard.mjs';

// The shape of a goal turn that blocked on a service: the same read-only wait
// ran again after its first run was cut, holding two queued human messages.
const wait = "cd /srv/example; timeout 595 bash -c 'while systemctl --user is-active -q example-check; do sleep 5; done'; echo done";

test('blocking waits are recognized without catching ordinary work', () => {
  for (const command of [wait, 'sleep 600', 'gh run watch 123 --exit-status', 'tail -f /var/log/example.log',
    'until curl -sf http://127.0.0.1:9/health; do sleep 10; done', 'journalctl --user -f -u example']) {
    assert.equal(blockingWait(command), true, command);
  }
  for (const command of ['cargo test', 'sleep 2 && ls', 'git log --oneline -5', 'python3 train.py --epochs 3',
    'echo "while we wait, sleep 5 seconds"'.replace('while', 'whilst')]) {
    assert.equal(blockingWait(command), false, command);
  }
});

test('a goal turn caps a blocking wait and never repeats one already cut', async () => {
  const decisions = [];
  const hooks = waitGuard({ record: entry => decisions.push(entry) });
  const pre = (command, extra = {}) => hooks.PreToolUse[0].hooks[0](
    { hook_event_name: 'PreToolUse', tool_name: 'Bash', tool_input: { command, timeout: 600000, ...extra } });
  const post = (command, response, duration) => hooks.PostToolUse[0].hooks[0](
    { hook_event_name: 'PostToolUse', tool_name: 'Bash', tool_input: { command, timeout: WAIT_CAP_MS },
      tool_response: response, duration_ms: duration });

  const first = await pre(wait);
  assert.equal(first.hookSpecificOutput.permissionDecision, 'allow');
  assert.equal(first.hookSpecificOutput.updatedInput.timeout, WAIT_CAP_MS);
  assert.equal(first.hookSpecificOutput.updatedInput.command, wait);
  // Work, short commands and background launches are left alone.
  assert.deepEqual(await pre('cargo test'), {});
  assert.deepEqual(await pre(wait, { run_in_background: true }), {});

  // The wait ends cut: the shell's own timeout terminated it.
  await post(wait, { stdout: 'Terminated\nactive', stderr: '', interrupted: false }, 9000);
  const again = await pre(`  ${wait.replaceAll(' ', '  ')} `);
  assert.equal(again.hookSpecificOutput.permissionDecision, 'deny');
  assert.match(again.hookSpecificOutput.permissionDecisionReason, /already cut/);
  assert.deepEqual(decisions.map(entry => entry.decision), ['capped', 'refused']);

  // A wait that finished on its own may run again; one cut by the Bash cap may not.
  const other = 'while test ! -f /tmp/example-ready; do sleep 5; done';
  await post(other, { stdout: '', stderr: '', interrupted: false }, 4000);
  assert.equal((await pre(other)).hookSpecificOutput.permissionDecision, 'allow');
  await hooks.PostToolUseFailure[0].hooks[0]({ hook_event_name: 'PostToolUseFailure', tool_name: 'Bash',
    tool_input: { command: other }, error: 'Command timed out', duration_ms: WAIT_CAP_MS });
  assert.equal((await pre(other)).hookSpecificOutput.permissionDecision, 'deny');
});
