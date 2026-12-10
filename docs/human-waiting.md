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
`retained_unsent` without a delivered late packet, captured within the last
two hours), leaves out the root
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

The console worker installs the guard in every console's settings. Only
originals still **queued** count; one already pasted into the running turn
(steering) is taken at its next tool boundary and never refuses a tool.

- **PreToolUse** (`adapters/claude/human-waiting-hook.py`). Its command starts
  with a shell test of the marker, so a turn with nobody waiting runs no
  interpreter. Once the oldest queued original is 20 seconds old, the blocking
  tools (`Poll`, `REPL`, `Bash`, `Agent`/`Task`, `Monitor`, `Workflow`,
  `TaskOutput`) are refused with "Ana is waiting (N msgs, Xs): reply now, end
  the turn; continue work in the next turn or in subagents." Background `Bash`
  and `Agent` launches stay allowed. From 60 seconds on every tool of the main
  conversation is refused, except in a Gateway turn the human drives
  (`turn-human` in the console state), which keeps its ordinary tools: the
  turn ends at its next tool boundary without an Escape, so no running tool is
  cut. Subagents' own tool calls are never refused. Decisions are kept in the
  console's `human-waiting-decisions.jsonl`, without text.
- **Stop.** The console has one Stop hook, `console-hook.py`, which logs the
  event and runs the guard's Stop side. It never blocks. When a native goal is
  active and a queued original waits, or the session holds its own goal, it
  answers `continue: false` with a `[human-waiting guard]` reason. That ends
  the native `/goal` continuation (Claude Code gives `continue: false`
  precedence over the goal's own block), so the console goes idle and Gateway
  delivers the message. The goal stays set; Claude shows it paused until the
  next message. Without an active goal the Stop is unchanged.

The same Stop side also pauses a native goal that cannot progress, with nobody
waiting:

- **Refused outside a turn.** When the console's `gateway` MCP refuses an
  operation because no Gateway turn holds the controller (for example a
  `session_request` a goal's last step needs), it records it
  (`out-of-turn-blocked.json`). The next Stop ends the continuation ("the
  goal's next step (session_request) needs a Gateway turn…"). The next typed
  prompt clears it.
- **Repetition.** More than three automatic continuations in a row whose
  replies are near-identical to the one before (normalised text, similarity
  at least 0.9; short replies must match exactly) end the continuation.

The worker treats any Stop receipt with `preventedContinuation: true` after
the answer as the turn's terminal (also in retained recovery), whichever
Gateway hook ended it, whatever goal feedback or notice rows Claude writes
around it. Outside a Gateway turn the console forwarder posts "Goal
continuation held." to the topic, so a held goal is visible.

A paired human's attachment original steers a running Claude turn like text
(docs/conversation-files.md), so once steered it counts as steering and never
refuses a tool.

Steering is unchanged. The guard covers what steering cannot: turns that did
not negotiate steering, native work that continues after its Gateway turn
closed, and single tool calls that wait for minutes.

## The session's own goal, in any circumstance

`session_goal` on the console's `gateway` MCP server acts on the session's
own goal also when no Gateway turn holds the controller (a native goal
continuation, a restart, a hook). For the own topic (no `selector`):

- The hold (`own-goal.json` in the console state) is tied to the exact goal,
  the uuid of the `goal_status` row that set it, and ends with the next typed
  prompt. A new `/goal`, also the human's with the same text, or the human's
  next message always overrides it.
- `pause` and `resume` are always applied in the console: the Stop hook ends
  every continuation of the held goal from the next Stop on.
- `clear`, `complete` and `set` go to Gateway when a turn is open. When
  Gateway admits them it records, types and announces them as before, and the
  hold applies at once. When Gateway refuses (a Coordinated Stop holds the
  topic, an arbiter topic) the change ends there: there is no local fallback.
- Without a Gateway turn the console forwarder applies them. It asks Gateway
  first (`topics own-goal-allowed CHAT THREAD` on the owner socket); a
  Coordinated Stop or arbiter topic refuses: `set` is dropped and announced,
  `clear` keeps holding continuations without typing. Otherwise it types the
  native `/goal clear` or `/goal <condition>` with the console's own keystroke
  helper, only with the writer lease free (never waited for) and, checked
  again under the lease, no Gateway turn, Claude idle and an empty composer.
  At most three attempts; only a native goal sentinel written after the
  keystroke confirms it. Writes to the hold are compare-and-swap on its
  operation id.
- Every local change is announced in the topic ("Paused its own goal",
  "Cleared its own goal", or why it was not applied). `status` reports the
  native goal and the hold.

Another topic's goal (`selector`) still goes through a Gateway turn.

A session's goal set travels to its Claude console as a queued `/goal`
input, delivered at the next turn boundary. A later `clear`, `pause` or
`complete` from a session, or the human's own `/goal`, withdraws every such
set for that topic that has not crossed the native submission fence, so a goal
that is already over is never started afterwards (Harmonic Flow incident,
2026-12-09). Human text and goal controls (clear, pause, resume, status) are
never withdrawn. The withdrawal runs before the clear or pause itself is
admitted, so it never withdraws the change that caused it. A pause, clear or
complete a session applies in its console without a Gateway turn reaches the
same withdrawal through the console forwarder (owner control
`topics own-goal-withdraw CHAT THREAD`), once per change.

A session blocked on a step it cannot do from its turn calls `session_goal`
`pause`: it works inside native goal continuations and ends the loop at the
next stop.

## Not covered

- The default marker directory is per Unix user. Two Gateways of one user
  must set distinct `human_waiting_dir` values.
- A goal waiting for the human's answer while nobody has written yet is not
  covered here (see the repetition guard).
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
