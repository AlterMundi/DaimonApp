# Human waiting: a console never holds the human

A paired human's message must never wait behind a console that keeps a turn
open: a long wait on subagents (`Poll`, a long `REPL` await, a blocking
`Bash` loop) or a native `/goal` that keeps continuing. This is enforced by
mechanism, not by the model remembering a rule. It costs nothing while nobody
waits. Nothing here sends a global Stop, cancels a tool or discards work.

## Marker (Gateway)

The silence supervisor (`src/app/silence.rs`, every `interval_seconds`)
lists the paired human's originals that are not yet incorporated by their
native session (phases `queued`, `submitting`, `steering`,
`retained_unsent`, captured within the last two hours), leaves out the root
the topic is executing, and writes one marker per console:

`<dir>/<session>.json`, where `<session>` is the Gateway session that names
the console (`topicId`), `<dir>` is
`[interaction.supervision] human_waiting_dir` (default
`~/.local/state/dm-human-waiting`):

```json
{"schema":"telecodex.human-waiting/v1","topic":"23","count":2,
 "oldestCapturedAt":1765230000,"queued":1,"queuedOldestCapturedAt":1765230010,
 "steering":1,"steeringOldestCapturedAt":1765230000,
 "observedAt":1765230042,"validUntil":1765230050,"human":"Ana"}
```

The file is written atomically (0600), refreshed on every pass while someone
waits and removed when nobody does. Markers left by an earlier Gateway are
removed on its first pass. A marker past `validUntil` (three passes) is
ignored, so a stopped Gateway never keeps a console refused. Set
`human_waiting = false` to stop writing markers. `human` comes from
`[interaction.original_delivery] human_name`.

## Hooks (every Claude console)

The console worker installs two Claude Code hooks in every console's settings
(`adapters/claude/human-waiting-hook.py`). Each command starts with a shell
test of the marker (and, for Stop, of the session's own goal hold), so a turn
with nobody waiting runs no interpreter. `humanWaitingDirectory` in the console
profile overrides the directory.

- **PreToolUse.** Once the oldest waiting original is 20 seconds old, the
  blocking tools (`Poll`, `REPL`, `Bash`, `Agent`/`Task`, `Monitor`,
  `Workflow`, `TaskOutput`) are refused with "Ana is waiting (N msgs,
  Xs): reply now, end the turn; continue work in the next turn or in
  subagents." Background `Bash` and `Agent` launches stay allowed. From 60
  seconds on every tool of the main conversation is refused: the turn is
  interrupted at its next tool boundary without an Escape, so no running tool
  is cut and no work is lost. Subagents' own tool calls are never refused.
  Decisions are kept in the console's `human-waiting-decisions.jsonl`, without
  text.
- **Stop.** Never blocks. When a native goal is active and a human waits, it
  answers `continue: false` with a `[human-waiting guard]` stop reason. That
  ends the native `/goal` continuation (Claude Code gives `continue: false`
  precedence over the goal's own block), so the console goes idle and Gateway
  delivers the human's message. The goal stays set; Claude shows it paused
  until the next message. Without an active goal the Stop is unchanged.

The worker treats such a Stop receipt as the turn's terminal (also in retained
recovery), whatever goal feedback or notice rows Claude writes around it.
Outside a Gateway turn the console forwarder posts "Goal continuation held."
to the topic, so a held goal is visible.

Steering is unchanged: a human original admitted into a running turn is still
pasted at once and taken at the next tool boundary. The guard covers what
steering cannot: turns that did not negotiate steering, native work that
continues after its Gateway turn closed, and single tool calls that wait for
minutes.

## The session's own goal, in any circumstance

`session_goal` on the console's `gateway` MCP server acts on the session's
own goal also when no Gateway turn holds the controller (a native goal
continuation, a restart, a hook). For the own topic (no `selector`):

- `pause` and `resume` are always applied in the console: the session
  writes its hold (`own-goal.json` in the console state, tied to the goal
  condition) and the Stop hook ends every continuation of that goal from the
  next Stop on. A new goal makes an old pause stale and it is removed.
- `clear`, `complete` and `set` are sent to Gateway when a turn is open
  (Gateway records, types and announces them as before) and are also held
  locally at once. Without a Gateway turn the console forwarder types the
  native `/goal clear` or `/goal <condition>` when Claude is idle, its
  composer is empty, no Gateway turn is active and the writer lease is free
  (never waited for), and confirms it by the native goal sentinel.
- Every local change is announced in the topic by the forwarder ("Paused its
  own goal", "Cleared its own goal", …). `status` reports the native goal and
  the hold.

Another topic's goal (`selector`) still goes through a Gateway turn.

## Not covered

- Codex and the other harnesses read no marker yet; Codex steers natively
  through `turn/steer`. The SDK worker keeps its Bash wait guard
  (`wait-guard.mjs`).
- A single long non-wait foreground tool (a build) runs until it returns; the
  next boundary is then refused.
- That `continue: false` ends a native goal continuation was read from the
  Claude Code 2.1.332 bundle and is covered by fixtures; qualify it on a live
  console before relying on it.

## Tests

`cargo test human_waiting waiting_marker` (store query, marker write, refresh,
removal) and `python3 -B adapters/claude/human-waiting-test.py` (hook
decisions, installed shell fast path, guard Stop terminal, own goal without a
Gateway turn, forwarder typing rules).
