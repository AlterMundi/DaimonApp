// Ends a turn whose native goal only waits.
//
// A goal that waits for a person refuses the end of the turn, the model says
// "waiting" again, and Claude Code gives up only after nine refusals. This Stop
// hook ends the turn after two replies in a row without a tool call. The goal
// stays set, so the next message goes on with it.

const REPLIES_WITHOUT_WORK = 2;

/** The turn's SDK hooks with the yield added. One call per turn. */
export function goalYield(hooks, onYield = () => {}) {
  let worked = false;
  let bare = 0;
  // A hook, not the event stream: Claude waits for it before the tool runs, so
  // a slow reader can never make working replies look idle.
  const tool = async () => {
    worked = true;
    return {};
  };
  const stop = async input => {
    // Set only when a goal (or another Stop hook) refused the previous end.
    const refused = input.stop_hook_active === true;
    bare = worked ? 0 : refused ? bare + 1 : 1;
    worked = false;
    if (!refused || bare < REPLIES_WITHOUT_WORK) return {};
    onYield();
    return { continue: false, stopReason: 'The goal waits. It stays set and goes on with the next message.' };
  };
  return {
    ...hooks,
    PreToolUse: [...(hooks.PreToolUse ?? []), { hooks: [tool] }],
    Stop: [...(hooks.Stop ?? []), { hooks: [stop] }],
  };
}
