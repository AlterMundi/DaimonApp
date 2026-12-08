import { execFile } from 'node:child_process';

const GUARDED = new Set(['Agent', 'Task', 'Workflow']);
const EXEMPT = new Set(['Explore', 'Plan', 'claude-code-guide', 'web-fetch', 'statusline-setup']);
const LINE = /^[ \t>*_-]*Plan-Ref:[ \t]*(\S+)/im;
const FORM = /^(?:[a-z][a-z0-9]{0,11}-[0-9a-f]{8,32}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i;
export const FIX = 'Work launch needs a plan reference: add a first line "Plan-Ref: <item>" (e.g. cg-1a2b3c4d), '
  + 'or record the agreement first with work_record.py new "<what we agreed>".';
const REASONS = { 3: 'is closed', 4: 'has its state in conflict', 2: 'is not in the work record' };

const deny = reason => ({ hookSpecificOutput: { hookEventName: 'PreToolUse', permissionDecision: 'deny',
  permissionDecisionReason: reason } });

function refCode(workRecord, reference, timeoutMs) {
  const [program, ...args] = workRecord.command;
  return new Promise(resolve => {
    execFile(program, [...args, 'ref', reference, '--root', workRecord.root], { timeout: timeoutMs },
      (error, _stdout, stderr) => resolve({ code: error ? (typeof error.code === 'number' ? error.code : -1) : 0, stderr }));
  });
}

/** SDK PreToolUse hooks: subagent and workflow launches cite their work record item. */
export function planRefGuard({ workRecord, record = () => {}, timeoutMs = 10000 } = {}) {
  const pre = async input => {
    try {
      if (!GUARDED.has(input.tool_name)) return {};
      const tool = input.tool_input ?? {};
      if (EXEMPT.has(tool.subagent_type)) return {};
      const text = Object.values(tool).filter(v => typeof v === 'string').join('\n');
      const found = LINE.exec(text);
      if (!found) { record({ decision: 'denied', reason: 'plan_ref_missing' }); return deny(FIX); }
      const reference = found[1].replace(/[.,;)]+$/, '');
      if (!FORM.test(reference)) return deny(`Plan-Ref ${reference} is not a work record item. ${FIX}`);
      if (workRecord?.root && workRecord?.command?.length) {
        const { code, stderr } = await refCode(workRecord, reference, timeoutMs);
        if (REASONS[code]) return deny(`Plan-Ref ${reference} ${REASONS[code]}. ${FIX}`);
        if (code !== 0) throw new Error('work record unavailable: ' + String(stderr).slice(0, 200));
      }
      return {};
    } catch (error) {
      record({ decision: 'allowed', reason: 'plan_ref_guard_error', detail: String(error?.message ?? error).slice(0, 300) });
      return {};
    }
  };
  return { PreToolUse: [{ matcher: 'Agent|Task|Workflow', hooks: [pre] }] };
}
