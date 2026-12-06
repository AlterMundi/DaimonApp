// The session_goal tool every Gateway session sees beside interaction_controller.
// It forwards to the controller operation of the same name; Gateway decides how
// the selected topic's harness applies it and attributes the change.
export const SESSION_GOAL = Object.freeze({
  name: 'session_goal',
  operation: 'session_goal',
  actions: ['set', 'status', 'pause', 'resume', 'complete', 'clear'],
  description: 'Manage your own goal without the human typing /goal: set or update it (with a condition), '
    + 'pause, resume, mark it complete, clear it or read its status. Defaults to this topic; selector names '
    + 'another owned topic of this being (or general). Gateway applies it at the next turn boundary, '
    + 'announces it in the topic as set by you and shows it in /status. The human\'s /goal always overrides it.',
});

export const SESSION_GOAL_SCHEMA = Object.freeze({
  type: 'object', required: ['action'], additionalProperties: false,
  properties: {
    action: { type: 'string', enum: SESSION_GOAL.actions },
    condition: { type: 'string', minLength: 1, maxLength: 4000,
      description: 'set only: the goal condition or objective.' },
    selector: { type: 'string', minLength: 1, maxLength: 128,
      description: 'Optional stable topic selector such as t123, or general. Default: this topic.' },
  },
});

/** The controller call for a session_goal tool invocation, or undefined when invalid. */
export function sessionGoalCall(args) {
  if (!args || typeof args !== 'object' || Array.isArray(args)) return undefined;
  const { toolSummary, ...rest } = args;
  const keys = Object.keys(rest);
  if (!keys.every(key => ['action', 'condition', 'selector'].includes(key))) return undefined;
  if (!SESSION_GOAL.actions.includes(rest.action)) return undefined;
  if (rest.condition !== undefined && (typeof rest.condition !== 'string' || !rest.condition.trim()
      || rest.condition.length > 4000)) return undefined;
  if (rest.selector !== undefined && (typeof rest.selector !== 'string' || !rest.selector.trim()
      || rest.selector.length > 128)) return undefined;
  return { operation: SESSION_GOAL.operation, arguments: rest };
}
