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
(steering) is taken at its next tool boundary and does not count here. It owes
its own visible answer instead (see "A steered human message owes a visible
answer" below).

- **PreToolUse** (`adapters/claude/human-waiting-hook.py`). Its command starts
  with a shell test of the marker, so a turn with nobody waiting runs no
  interpreter. Once the oldest queued original is 20 seconds old, the blocking
  tools (`Poll`, `REPL`, `Bash`, `Agent`/`Task`, `Monitor`, `Workflow`,
  `TaskOutput`) are refused with "Ana is waiting (N msgs, Xs) with messages
  you cannot see yet: Gateway delivers them once this turn ends. End the turn
  now, without answering or guessing them; you will read them in the next
  turn. Continue work there or in subagents." The queued texts are not in the
  running turn, so the guard never asks for an answer to them (2026-12-10: a
  "reply now" refusal produced a reply saying the messages were not visible).
  Background `Bash`
  and `Agent` launches stay allowed. From 60 seconds on every tool of the main
  conversation is refused, except in a Gateway turn the human drives
  (`turn-human` in the console state), which keeps its ordinary tools: the
  turn ends at its next tool boundary without an Escape, so no running tool is
  cut. Subagents' own tool calls are never refused. Decisions are kept in the
  console's `human-waiting-decisions.jsonl`, without text.
- **Stop.** The console has one Stop hook, `console-hook.py`, which logs the
  event and runs the guard's Stop side. It never blocks. When a native goal is
  active and a queued original waits, the session holds its own goal, or
  the console reports active background work, it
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

A paired human's original keeps steering into a running Claude turn after
that turn published a live reply to an earlier steer: only the turn's own
final answer closes it to steering. A Telegram reply that quotes an answer the
same running turn already published also steers in, with the quoted excerpt,
because the native session wrote that answer. Live 2026-12-10, both were held
for a fresh turn while a native goal kept the turn running, so the guard
refused tools for messages the model could not see.

Steering is unchanged otherwise. The guard covers what steering cannot: turns that did
not negotiate steering, native work that continues after its Gateway turn
closed, and single tool calls that wait for minutes.

## A steered human message owes a visible answer

Nicolás, 2026-12-10: the answer to a message he writes while a turn runs must
never be lost, and this is enforced by mechanism, not by the model remembering
it. A human message steered into the running turn therefore owes a visible
answer before the main conversation runs another tool.

- **Record (console worker).** When it pastes a steer whose author kind is
  `human` (`steer_author_kind`), the worker adds its input id to
  `steers-owed.json` in the console state (0600,
  `{"schema":"telecodex.steers-owed/v1","turn":…,"steers":[{"id":…,"live":true,"since":…}],"validUntil":…}`).
  `live` says whether the steer asked for a marked reply. Session requests
  and session context (a relayed result, a session's own goal) never owe one.
  The record is removed at the start and in the `finally` of every turn, an
  id is dropped once its answer was published (`steer_reply`), and a record
  past `validUntil` (one hour) is ignored, so a worker that died leaves no
  lasting refusal.
- **Enforce (PreToolUse).** The hook's shell test also passes when the record
  exists. For each owed id the hook reads the transcript tail after
  `[Gateway original <id>]`. It allows the tool once a main-thread assistant
  row has visible text that opens with a closed
  `[Gateway reply <id>] … [Gateway end reply <id>]` block (with live
  replies; it may follow other closed marked blocks or closed
  `[Gateway update]` blocks, as the worker reads it), or any visible text
  without live replies. Thinking never counts, nor a subagent's text, nor an
  unclosed block. Otherwise it refuses with "<Human> wrote [Gateway original
  <id>] while you worked and has no visible answer yet: answer <Human> in
  visible text first, using [Gateway reply <id>] … [Gateway end reply <id>],
  then call the tool again." The name comes from Gateway's waiting marker
  when one exists, else "the human". An original not yet in the transcript
  owes nothing yet. Subagents are exempt from the parent's human-waiting gate.
  A dedicated `Poll` hook runs even with neither marker present. It denies
  the fourth consecutive poll after three identical pending results, the
  ninth after eight consecutive polls with changing results, or another poll
  after six distinct completed polls were observed in that subagent's last
  ten minutes. Interleaved REPL calls and duplicate journal rows do not reset
  or inflate that window. Limits are per subagent; there is no seat hold or
  parent cancellation. The refusal asks for partial work to be returned to
  the parent. Stop is never
  held: the model can always answer or end the turn. The decision does not
  depend on the answer being published, so nothing waits on Gateway.
  Refusals are logged as `owed_reply` or `subagent_poll_stop` in
  `human-waiting-decisions.jsonl`. Existing consoles pick up the dedicated
  matcher when they next load their console settings.
- **Same message, one retry.** Claude Code keeps the text written beside a
  tool call. Interactive 2.1.346 records it while PreToolUse runs, about 0.1 s
  after it starts, and the hook waits up to 0.3 s for that; 2.1.332 was
  observed to record the message only after PreToolUse returned. There a reply
  written in the same message as the tool call is seen at the next call: at
  most one extra refusal, whose reason says to call the tool again unchanged.
  When the refused message held no text at all, the next refusal says that. Refusals log
  the refused call's `tool_use_id`; once that call's message is in the
  transcript and still holds no answer that counts, the next refusal says so
  and asks for the answer instead of another unchanged retry, so a malformed
  reply cannot loop on the same call.
- **Publish at once (worker).** A closed marked reply to a human steer in a
  message that calls a tool is sent as `steer_reply` as soon as the worker
  reads it, without waiting for the tool result, and is marked published. It
  is never the turn's text, so the answer at the turn's end does not repeat it,
  and a later restatement of the same block is not sent again. A marked reply
  in a finished reply (`end_turn`) remains the turn's answer as before.
- **Progress updates.** Later progress the model means for the human while it
  keeps working goes between a `[Gateway update]` line and a
  `[Gateway end update]` line in a message that calls a tool. The console
  forwarder posts each closed block once as its own message (source derived
  from the native message uuid and the block index, so Gateway deduplicates
  it), inside or outside a Gateway turn. Other text beside tool calls
  (narration) is not published, and update blocks are never the turn's text.
  The steer's delivery instructions name both markers.
- **Rollout.** A console reads its hook command when it starts; a console
  started before the owed-reply release gets its shell test at its next
  start, and until then runs the hook only while a waiting marker exists.
  First words use the same record and test, so every later console has them
  from its next Gateway turn, without a restart.

## A turn a human opens starts with words

After a paired human's message no turn goes to work in silence (#1687): the
first thing the human sees is what was understood and what will be done.

- **Record.** For a turn opened by a paired human original (`humanOriginal`, or
  a routed original whose provenance names the human and no session author) the
  console worker writes, before it types the message, `steers-owed.json` with
  `"opening":"<turn>"` and, when the words go where the turn's answer goes, the
  opening itself: `first-words-<turn>.json`. From then on only the forwarder
  writes it; it outlives the worker and the turn. It holds three facts:
  `answered` (`words`, `reply`, `answer`), `audience` (`human` or `withheld`,
  with the `pieces` or `replies` still to post) and `notice` (`owed`, then
  `told`). Goal continuations, session requests and results, notifications and
  heartbeats write no opening. An original submitted again keeps its opening as
  it is; the worker removes one only when it created it for an original that was
  provably not submitted.
- **Publish at once (forwarder).** While an opening has no answer the forwarder
  follows the transcript every 0.3 s, row by row whatever their size. The first
  visible text beside a tool call is posted as its own message, with the native
  message uuid as source. Each part is done only with Gateway's receipt;
  otherwise it is offered again under the same source. `topics console-output`
  answers `receipt`: `new`, `same` (already retained under that source),
  `suppressed`, `empty` (only protocol metadata) or `none` (not retained). An
  exit status alone is no receipt. Nothing depends on the worker, so its death
  or a forwarder restart neither loses nor repeats the words, and the turn's
  answer does not contain them.
- **A steer's marked reply** is sent by the worker (`steer_reply`), and its text
  in the transcript does not prove that it was. The forwarder offers it to
  Gateway as that steer's reply (`topics console-output` with
  `steer=<id>,session=<native session>`). Gateway answers `same` when it holds
  that steer's reply, `running` while the turn runs and its worker can still
  hand it over, and otherwise publishes it as the worker's frame would have been,
  under the same identity, so the two can never both publish. Until Gateway
  holds it the opening is not answered and an owed notice stays owed (it is not
  sent while Gateway says `running`). A reply Gateway refuses for over a minute
  is offered once a minute.
- **Enforce (PreToolUse).** A main-conversation tool is refused until the human
  has the words, the answer or the system notice; where the words are not posted
  on their own, until the transcript holds visible text after the original. An
  original the transcript does not show yet is still owed. Without text the
  refusal asks for what was understood and what will be done, in the human's
  language; text in the same message as the tool call works. The hook waits up
  to 1 s for that message to be recorded and up to 5 s for the receipt (normally
  well under a second); without it the refusal says that the words are written
  and only asks to call the tool again. After two refusals (parallel calls of
  one message count once) tools run, so neither a silent model nor a stalled
  sender holds the turn longer. Refusals are logged as `first_words`. Subagents
  are exempt.
- **No silence.** When the tools then run the hook leaves
  `first-words-<turn>.unheard`, which the forwarder moves into the record as an
  owed notice; words that Gateway suppressed owe it too. The forwarder posts one
  short system notice under one source: the message arrived and has no answer
  yet. It is offered until Gateway's receipt, also after the worker died, or
  until the session answered the human, which makes it obsolete. Words written
  later are still posted.
- **Retire.** A record goes once it owes nothing and its turn is no longer the
  running one. Unposted pieces and replies and an owed notice never expire. An
  opening that holds none is given up after a day, only when its turn is over
  and the transcript was read to its very end: one that is missing, unreadable,
  shorter than before or ends in an unfinished row keeps the opening and its
  offset.
- **Audience.** An original written in another conversation writes no opening
  record: its words stay in the console, and the answer goes where it always
  went. A session's input the model read before its first words leaves their
  audience undecided (`withheld`): they stay in the console, also when they are
  recovered later, and they answer nothing. The refusal then asks for a
  `[Gateway update]` block, which is explicitly for the human.

Every reader of `[Gateway original <id>]` (guard, forwarder, worker and
receipts) uses `gateway_packets` in `human-waiting-hook.py`: the first line of a
prompt, or of each `<pasted_content>` block when Claude Code submitted several
pastes as one prompt, names the packet. A marker that a body quotes never does.

## The session's own goal, in any circumstance

`session_goal` on the console's `gateway` MCP server acts on the session's
own goal also when no Gateway turn holds the controller (a native goal
continuation, a restart, a hook). For the own topic (no `selector`):

- The hold (`own-goal.json` in the console state) is tied to the exact goal,
  the uuid of the `goal_status` row that set it. A new deliberate `/goal`,
  an explicit resume (including when the awaited event arrives), or the
  next human message overrides the hold. Session requests, their results,
  attributed steers and native background notifications do not override it.
- `pause` and `resume` are always applied in the console: the Stop hook ends
  every continuation of the held goal from the next Stop on.
- Automatic re-arm checks for a hold before requesting another Gateway turn
  and rechecks before writing to the console. A stale request must not
  replace a held or superseded goal. Active background work holds ordinary
  continuations, but not a re-arm: a step the goal asked for and Gateway
  refused for lack of a turn gets its turn while that work runs. A human
  prompt queued since the request supersedes it too; attributed inputs and
  notifications do not. Right before typing, the worker checks again that
  Claude is idle and its whole composer is on screen and empty (the forwarder
  uses the same `empty_composer`); on any text or an unclear screen it types
  nothing, leaves the draft alone and requests the re-arm again for later.
- Background work can report at any moment of a re-armed turn. Once the goal's
  own terminal is confirmed the turn reads no further, and it leaves the
  forwarder every row it did not read, so the goal's answer and an independent
  report each reach the topic once, in either order. The worker keeps each
  turn's rows apart in `turn-rows` until the forwarder's cursor passed them, with
  no limit on their number, so however many turns close before its next pass
  hide nothing between them; two become one entry only when no row lies between.
  The verdicts in `interim-replies` are trimmed only once that cursor passed
  their rows. A record that cannot be read passes over nothing: the forwarder
  tries again. A worker that died closes no turn: the next turn closes it where it starts,
  because Gateway recovers that answer from the transcript.
- A goal's step that the guard ended counts as the turn's terminal like a met
  goal does: a human steer that arrives then is answered and closes the turn.
  The native goal's own status does not change.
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
- A turn opened by a slash command, also a human's `/goal`, owes no first words.
- Codex and the other harnesses read no marker and refuse no tool yet; Codex steers natively
  through `turn/steer`. The SDK worker keeps its Bash wait guard
  (`wait-guard.mjs`).
- A single long non-wait foreground tool (a build) runs until it returns; the
  next boundary is then refused.
- A model that never writes the closed marked reply keeps its tools refused
  until it answers or ends the turn; the record expires with the turn.
- That `continue: false` ends a native goal continuation was read from the
  Claude Code 2.1.332 bundle and is covered by fixtures; qualify it on a live
  console before relying on it.

## Tests

`cargo test human_waiting waiting_marker` (store query, marker write, refresh,
removal) and `python3 -B adapters/claude/human-waiting-test.py` (hook
decisions, owed replies, installed shell fast path, guard Stop terminal, own
goal without a Gateway turn, forwarder typing rules). Owed-reply publication,
first words and progress updates: `code-mode-worker-test.py` (`CompleteRepliesInsideATurn`,
`FirstWords` and the owed-reply turn fixture) and `console-forwarder-test.py`.
