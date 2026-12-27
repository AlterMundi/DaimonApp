# The general conversation on any harness

The general conversation (the interaction entry, `InteractionConfig::entry()`)
carries the integrator duties: mailbox intake, the mandatory echo, heartbeat
attention, routing and handoffs, returns from other conversations, the
integrating controller and goals. This document describes the harness-neutral
layer that lets those duties work whether Codex or Claude serves the general.

## Selection

```toml
[interaction]
general_harness = "claude"   # omitted or "codex" keeps Codex
[interaction.claude_foreground]
interaction_direct = true
worker_command = [".../gateway-worker.mjs", "--profile", "...", "--topic-models-v1", ...]
```

`general_harness = "claude"` requires an interaction-direct `claude_foreground`;
validation refuses anything else. The selection is configuration, read at
startup, so a switch is one restart and a rollback is the previous file.

## Duties as deliveries

Every internal return to the general (heartbeat attention with its mailbox
offers, workflow returns, routed returns, Live/foreground context) is already
reserved as one native return with an idempotency key (`return id`,
`attempt`) and a no-replay rule. `workflows::deliver` is the single sink and
now dispatches on the selected harness (`src/app/general.rs`):

| | Codex (default) | Claude |
|---|---|---|
| Idle general | native tool output of a new turn | attributed next-turn input |
| Busy general | steer of the running turn (not heartbeat) | steer of the running turn when the worker negotiated steering, else queued behind it (heartbeat waits for idle) |
| Readiness | `bounded_idle_readiness` | session busy or a running portable/delivery turn |
| Receipt | `workflow_native_outcome_attempt` | same, plus `general_deliveries` |

### Claude delivery

`general::deliver_claude` retains one row in `general_deliveries` keyed by
`{kind}:{return id}@{attempt}` (the same key cannot carry different content)
and queues it on the general's worker. `foreground::run_general_delivery` then:

1. starts a local turn on the general session and links the reservation to it
   (a heartbeat also claims its exact execution);
2. resumes the general's latest completed Claude session (human originals and
   deliveries share one native session; `general_continuation_on`);
3. sends the packet as attributed Gateway context (`humanOriginal: false`,
   `routedHuman` and `routedHostAccess`), with the general's topic and
   workspace so a Code Mode console keeps one session, and with the
   integrating controller bound to that exact delivery;
4. settles: `delivered` (reservation `accepted` with the native session id),
   `uncertain` once the worker committed it to a native session (never
   retried), or `retained_unsent` before that (the reservation's normal
   bounded retry applies).

A restart turns another writer's queued deliveries into `retained_unsent` and
its sending ones into `uncertain`, failing their local turns. Owner
diagnostics: `general deliveries` on the owner socket (receipts, no content).

### Steering a busy Claude general

Once a general turn's worker reports `steer_ready`, the turn is offered
(`AppShared::general_steer`) to later inputs until it ends:

- a paired human's plain-text original (app or Telegram) enters it as a steer
  with the human's priority, unless an earlier original still waits for its
  own turn. While an earlier steer is unresolved, a later original is held
  (`general_steer_held`) and released after it in ingress order, so a steer
  the worker refuses never runs after a later original;
- an attributed non-heartbeat return (workflow, routed, Live) enters it with
  its reservation linked to that turn.

Each steer is journaled (`conversation_inputs` / `general_deliveries`
phases `steering` → `accepted` on the worker's receipt) and settled with
the turn: replied/delivered and echoed with it, in ingress order, or
unconfirmed. A steer the worker proves unsent (rejected, or a turn that
requires a fresh execution) returns to the queue (an original) or to the
reservation's bounded retry (a return); anything that may have reached the
native session is never resent. An original that cannot be queued again
finishes known unsent (`retained_unsent`), a visible outcome. Without a steering offer, inputs queue as
before. The Codex general keeps its own session-worker steer path.

Human originals to a Claude-served general take the existing Claude route
(`capture_portable_turn` → `run_portable_turn`) without an explicit target,
and name the general's topic and workspace as above.

Like a routed Claude topic, such a turn negotiates native input acceptance
for the paired human's original (status `native_acceptance: observed`) and,
when the general is projected to a private Telegram chat with drafts, live
progress. A Telegram original remembers its update
(`general_telegram_originals`), so its native acceptance, or the receipt of
a steer, replaces the 👀 receipt with the ✍ reaction (`acceptance_reactions`).

## Fresh general and echo

- A Claude-served general without a Codex thread gets one stable binding anchor
  (`claude-general:<uuid>`) at startup. Duties, mailbox admission and the
  controller use it as the entry's binding identity; it is never resumed as a
  Codex thread.
- Telegram text originals (not commands) of a Claude-served general take the
  same Claude route. Their id derives from the update, so a repeated update is
  the same original.
- Voice and files take the same Claude route with the attachments contract of
  routed Claude topics (`WorkerTurn` attachments from the retained original
  file store):
  - a Telegram voice clip is transcribed and committed by its own journal,
    then admitted with its `TranscriptSource` proof; an app voice original is
    captured on the Claude route and admitted once its transcript commits.
    Claude receives the transcript under a `[Machine transcription of the
    human's clip]` header (audio SHA-256, source); a spoken slash command is
    ordinary speech, never a native goal command, and the echo reads
    `Your voice transcript`. A committed Telegram voice transcript sent while
    a Claude turn of the general runs steers into that turn with the same
    header, as text does. The original clip is retained and reaches the turn
    as an attachment (or, in a steer, a retained file reference);
  - app `files` and a `visual` selection, and direct Telegram documents and
    photos (caption as text), reach the worker as attachments. A repeated
    Telegram update is recognized before its media is downloaded again.
  - Reply and playback metadata are refused on the Claude route. Avatar
    interruption and foreground voice captures keep their existing paths.
    Telegram album members are separate originals.
- The mandatory echo of a completed Claude exchange is one pair: the
  attributed input (`You · app`, `Your voice transcript` or `Gateway · <duty>`),
  then the reply. It is published once per source when the turn settles.
- Telegram `/goal` in a Claude-served general is Claude's native goal
  command on the general's Claude route: `/goal`, `/goal <condition>` and
  `/goal clear` are originals of the paired human, keyed by the Telegram
  update (a repeated update is never a second turn), and the human is
  recorded as the goal's author. `/goal pause` and `/goal resume` get a
  plain notice and change nothing: the general's route does not carry the
  Gateway-held pause yet. A Codex general keeps the Codex goal RPC; it is
  never served by Claude because Codex is out of quota
  ([provider-quota.md](provider-quota.md)).
- `session_goal` from any of the general's own Claude turns (human
  originals, goal rounds, heartbeat, returns, Tribu and quota deliveries)
  sets, clears or reads the general's goal: a daimon controls its own goals
  freely. Each call becomes one attributed delivery of kind `goal`
  (`general_deliveries`) carrying the native `/goal` command to the general's
  native session at its next turn boundary, never as a human original. The
  same `request_id` under the same anchor is the same delivery. `complete`
  clears; `pause` and `resume` are not available yet. The controller's
  `goal` operation with selector `general` takes the same path.
- Repetition, not capability, is guarded (`general::goal_rearm_guard`):
  re-setting the goal already active (case and spacing aside) returns its
  receipt with `deduplicated: true` and queues nothing; more than five goal
  sets of the general within ten minutes are refused with a structured
  `goal_rejected` receipt (`guard: repetition`, `rule: velocity`) and one
  visible notice per window. This is the hook point for the topic repetition
  breaker; it adds no breaker of its own.
- A goal delivery queued by a previous Gateway process and never sent is
  requeued once at startup; one that may have been sent is never replayed.
- A goal round (a native `/goal <condition>` turn of the Claude-served
  general) never starves its duties: at each turn boundary, a heartbeat batch,
  routed or workflow return, Tribu original or quota continuation waiting
  behind goal rounds is served first, and the heartbeat queues its batch
  behind a running goal round instead of waiting for an idle general. Nothing
  is dropped or replayed; a Codex general's order is unchanged.
- Controller calls from the general's own Claude turns (human originals,
  deliveries, quota continuations) coordinate as the Codex general does:
  `coordination_inputs` lists the instructions accepted in that turn,
  `session_request` continues an attributed handoff and names `dispatch` for a
  direct original, and receipts are owned by the general's binding identity.
  A heartbeat batch is reviewed inside the delivery turn that carries it.
- In a duty delivery turn (heartbeat, workflow or routed return, Tribu,
  quota, alert or goal), the delivery itself is the turn's coordination
  parent: `coordination_inputs` lists it with author `general_delivery`
  (`eligible_human_parent: false`, never attributed to the human), and
  `session_request` and `session_goal` anchor on it, so the general can ask
  another topic with its own text and context from a heartbeat and receive
  the result. Only the exact running delivery turn retains it, once per
  delivery attempt, in the current admission generation.
- `inputs` lists the turn's own original first (`current_turn: true`), then
  up to twelve earlier originals of the general that a Claude turn already
  delivered (`current_turn: false`). `dispatch` admits any of them (`new`,
  `amends` or `context`), as a Codex general routes any retained original of
  its entry binding and admission generation; the earlier text is routed as
  the human wrote it, never as a new instruction of this turn. Tribu, signed
  Matrix and undelegated foreground originals stay on their own paths.
  `candidates` `inventory` is paged (`cursor`, `next_cursor`) to fit one
  worker frame.
- `topic_workspace` `status` and the live task operations (`publish_tasks`,
  `human_tasks`, `human_task`, `withdraw_task`) bind to the Claude turn's
  exact running controller execution, as the steer slot does on Codex.
  `adopt` and `set_cwd` are refused in every Claude general turn: they would
  bypass the busy and relocation fences; the owner workspace migration
  (prepare, commit, settle) moves the folder while the general is idle.
  `publish_tasks` deduplicates an ID within one logical turn, as on Codex.
- Every controller reply to a Claude execution is at most 24,000 characters.
  `capabilities` (then `{"cursor": next_cursor}`), `candidates` and
  `conversation` page to fit; any other larger reply is withheld whole as a
  `controller_reply_too_large` error naming the paging to use, never cut.
  Exceptions: a provisional `response_draft` is cut at 1,600 characters
  (`text_bounded`, `text_characters`); one conversation item or catalog
  operation larger than a page is replaced by a marker (read the item with
  `conversation_part`) and paging advances past it.

Role contract: [integrator-role-contract.md](integrator-role-contract.md). Boot:
[daimon-boot-checklist.md](daimon-boot-checklist.md). Cut-over and rollback:
[general-conversation-cutover.md](general-conversation-cutover.md).

### Heartbeat and mailbox

Mail is read and admitted without a model, keyed by the general's binding
identity (the fresh anchor or a retained Codex thread). The heartbeat offers it
only to an idle general: while a Claude turn runs it keeps the observation and
reserves nothing. When idle it delivers one attributed batch; the delivery turn
(its prompt is the batch) claims the heartbeat execution, so it settles
`completed` with the `claude-delivery:<turn>` identity, and the echo pair is
published once. Switching back to Codex (configuration plus restart) keeps the
binding and the Claude receipts, and dispatches the next batch through the
Codex sink again.

Fixtures: `src/app/general_fixtures_tests.rs` (heartbeat with mailbox offers on
both binding identities, routed returns across a restart, switch back to Codex).

### Tribu originals

With `[tribu] mode = "interaction"` on the entry, a Tribu original of a
Claude-served general becomes one attributed delivery (`general_deliveries`
kind `tribu`, keyed by its conversation input): `humanOriginal: false`, no
host access, its authenticated source record carried as attributed data. The
conversation input is handed to the journal in the same commit
(`general_delivery` phase), so no original route or Codex thread takes it. A
repeated admission is the same delivery; a restart leaves it known unsent
(requeued at most three times) or uncertain (never resent). The echo pair is
`Tribu · public request` and the reply. A Codex general keeps its route.

### A delivery its worker never wrote

A worker can end after Gateway committed a delivery and before it wrote
anything (`gateway_submission_not_recorded`), or with a console draft that
never reached Enter (`console_draft_not_submitted`). It proves that with
`not_submitted`, so the delivery is `retained_unsent`, not `uncertain`: it is
queued again within its own bound, and its turn takes the marker of an
original that was never released (`claude_console_unreleased:<turn>`). Every
path that looks for the session to resume passes over that turn, so the next
message of the person continues the session of the turn before it. If another
input entered the same turn, or the worker names another session, nothing is
proven and the delivery is uncertain.

That decision is taken once, when the turn ends, and kept with it. The recorded
reason alone proves nothing later, because an outcome that was uncertain or named
another session leaves the same one: a delivery that is `uncertain`, also one
that an earlier release left, stays so until its owner settles it.

### Settling an uncertain delivery

An `uncertain` delivery (a restart while the worker held the input) blocks
the general's native session: the next delivery is refused before
submission (`topic_native_session_unavailable`). The owner settles it on the
owner socket with the evidence observed:

    daimon-gateway --control PROFILE general deliveries
    daimon-gateway --control PROFILE general settle-uncertain DELIVERY_ID EVIDENCE

The delivery becomes `settled` with `{evidence, settled_at, native_session,
replayed: false}`; its input is never resent and later turns continue the same
native session. Telegram cannot issue it. It does not clear an unresolved heartbeat execution
(`claude-delivery:<turn>`): see [interaction.md](interaction.md).

For an uncertain **human text original from Telegram**, use the original's
Conversation input UUID, not a delivery or native turn ID:

    input reconcile-general-original CHAT THREAD INPUT_UUID

This local owner command requires the exact current native session and an idle,
unattached console with an empty composer. For a stopped console, the worker
instead requires the persisted native ID, no resident writer, and a host boot
later than the failed attempt with no transcript changes since that boot. The
worker checks the full bounded transcript for the original's marker and text.
Missing evidence, a native match or a changed binding leaves the original
unsettled. Gateway checks again for a native acceptance when writing the
digest-only receipt. Settlement does not requeue the original; it lets a
subsequent original continue the same session.

## Remaining gaps

Pause and resume of the general's Claude goal from Gateway. Voice, files and
steering are fixture-qualified; their live receipt in the served general (a
steer into a running console turn included) is not yet observed.

`scripts/integrator_claude_qualification.py` lists every duty with its fixtures
(`--rust` runs them; `--config` checks a receiving Gateway TOML read-only). The
fleet checklist is [integradora-qualification.md](integradora-qualification.md).
