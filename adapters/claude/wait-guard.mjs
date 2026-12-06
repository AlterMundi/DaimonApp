// A Bash guard for blocking waits in SDK turns.
//
// A turn (and a native goal inside it) can block on a shell loop that waits
// for a service or a run. While it blocks, queued human messages wait too.
// The guard caps such a wait's Bash timeout, and once a wait was cut (by its
// own timeout, the Bash timeout or an interruption) the identical wait is
// refused for the rest of the turn instead of blocking again.

export const WAIT_CAP_MS = 120_000;

const LOOP_WAIT = /\b(?:while|until)\b[\s\S]*\bsleep\s+\d/;
const WATCH = /\bgh\s+run\s+watch\b|\bgh\s+pr\s+checks\b[^;&|]*--watch\b|\btail\s+(?:-[A-Za-z]*f\b|--follow\b)|\bjournalctl\b[^;&|]*\s(?:-f|--follow)\b/;
const SLEEP = /(?:^|[;&|(]\s*|\bdo\s+|\bthen\s+)sleep\s+(\d+(?:\.\d+)?)([smh]?)\b/;
const UNIT = { '': 1, s: 1, m: 60, h: 3600 };

/** Whether a Bash command line blocks on a wait rather than doing work. */
export function blockingWait(command) {
  if (typeof command !== 'string' || !command.trim()) return false;
  if (LOOP_WAIT.test(command) || WATCH.test(command)) return true;
  const sleep = SLEEP.exec(command);
  return sleep !== null && Number(sleep[1]) * UNIT[sleep[2]] >= 30;
}

const key = command => command.trim().replace(/\s+/g, ' ');

function cut(input) {
  if (input.is_interrupt === true) return true;
  if (Number.isFinite(input.duration_ms) && input.duration_ms >= WAIT_CAP_MS * 0.95) return true;
  const text = JSON.stringify(input.tool_response ?? input.error ?? '');
  return /"interrupted":true|\bTerminated\b|timed out|exit code 124\b/i.test(text);
}

/** SDK hooks for one turn: PreToolUse caps and refuses, PostToolUse(Failure) records cut waits. */
export function waitGuard({ capMs = WAIT_CAP_MS, record = () => {} } = {}) {
  const cutWaits = new Set();
  const pre = async input => {
    const tool = input.tool_input ?? {};
    if (input.tool_name !== 'Bash' || tool.run_in_background === true || !blockingWait(tool.command)) return {};
    if (cutWaits.has(key(tool.command))) {
      record({ decision: 'refused', reason: 'repeated_cut_wait' });
      return { hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny',
        permissionDecisionReason: 'This identical blocking wait was already cut in this turn. Do not run it '
          + 'again: check the state once without waiting, run the wait with run_in_background and continue '
          + 'with other work, or finish this reply and say what is still pending.' } };
    }
    if ((tool.timeout ?? capMs) <= capMs) return {};
    record({ decision: 'capped', reason: 'blocking_wait' });
    return { hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'allow',
      updatedInput: { ...tool, timeout: capMs },
      additionalContext: `Blocking waits are capped at ${capMs / 1000} seconds so queued messages are not held.` } };
  };
  const post = async input => {
    const tool = input.tool_input ?? {};
    if (input.tool_name === 'Bash' && tool.run_in_background !== true && blockingWait(tool.command) && cut(input)) {
      cutWaits.add(key(tool.command));
    }
    return {};
  };
  return {
    PreToolUse: [{ matcher: 'Bash', hooks: [pre] }],
    PostToolUse: [{ matcher: 'Bash', hooks: [post] }],
    PostToolUseFailure: [{ matcher: 'Bash', hooks: [post] }],
  };
}
