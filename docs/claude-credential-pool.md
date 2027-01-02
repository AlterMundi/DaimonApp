# Claude credential pool

Gateway can run Claude topics on several Claude subscription plans, called
**pool slots**. One broker on the receiving host (ITACA) owns the choice of
slot. This document describes the design, the operations and how a human
adds a plan. It never names accounts. Refer to a plan only by its slot name,
for example `ai003`.

## Design

- **One host, no credential movement.** Each slot is a private
  `CLAUDE_CONFIG_DIR` on ITACA, created by one interactive `claude` login.
  Credentials never leave that directory. Do not copy them to another host,
  directory or artifact. A body on another host does not use these slots.
  Serving it would need remote execution on ITACA, which this pool does not
  provide. Such a body uses this same pool through a seat proxy on this host,
  under qualification: see [fleet-body-claude-pool.md](fleet-body-claude-pool.md).
- **Broker.** `adapters/claude/account-pool.py` with the private pool file
  and `rotation.sqlite3` in its `stateDirectory`. Every Claude worker on the
  host calls it and serializes on one immediate SQLite transaction.
  Operations: `select`, `handoff`, `decide`, `begin-transfer`, `transfers`,
  `capacity`, `observe`, `limit`, `report`, `prepare-slot`, `enroll`,
  `sync-profile`, `release`, `loop-verdict`, `breaker-alerts` and
  `breaker-drain`. The [pool breaker](#pool-breaker) never moves a session
  the loop guard judged stuck to another seat (a valid loop rotates) and holds
  only on sustained request velocity.
- **One profile for every slot.** Which account serves a session must not
  change its skills, plugins or MCP servers. See
  [Canonical slot profile](#canonical-slot-profile).
- **Assignment.** A native Claude session is pinned to one slot. Topic turns
  of the SDK worker select through the broker. Native subagents run inside
  their parent session's process and use its slot.
- **Balancing.** A fresh session takes the verified slot with the most
  headroom: one minus the highest utilization among its observed windows
  (`five_hour`, `seven_day`, `seven_day_opus`, `seven_day_sonnet`).
  Ties go to the slot with fewer sessions active in the last five hours, then
  to rotation order. A window whose reset has passed counts as free. Fresh
  sessions and moves rank by headroom minus what the slot's observed burn
  would use before a turn boundary (20 minutes), so load spreads away from a
  slot that is being spent fast. Every slot floats above a 20% floor; see
  [Floating above the floor](#floating-above-the-floor).
- **Moves of seat-proxied sessions happen per request.** The seat proxy holds
  the credential, so a proxied session (a body's console, or a pool-host
  console moved onto the proxy) changes seats between two model requests,
  also in the middle of a turn and while its subagents work. Nothing
  restarts and nothing is copied. See
  [Floating above the floor](#floating-above-the-floor).
- **Moves of consoles on a slot directory happen at the limit.** A session
  moves when its slot is limited,
  expired, logged out or draining. Early (headroom) moves restart the console
  and stop its running subagents, so they are off unless the pool file sets
  `"proactiveMoves": true`. Even then, a session never moves early while its
  subagents work: the offer, the commit and the console's last check before
  stopping all refuse it. With early moves on, at the next turn boundary an
  active subscription can move if another verified slot has at least 15
  percentage points more headroom. The threshold is the larger of 15% and the
  slot's projected use until the following boundary (its burn per minute from
  two consecutive observations, times 20 minutes). A session does not move
  early again within 15 minutes. An older release refuses a pool file with
  `proactiveMoves`: remove the key before selecting one. The floor is the
  pool's 20% (`FLOAT_FLOOR`). Because the move needs an idle console, a busy
  console (a long turn, running subagents) cannot take it: on the pool host
  every quota transfer of 2026-12-09 06:18–07:54 was refused as
  `console_not_idle` and the session ran into the limit. Move such consoles
  onto the seat proxy ([Pool-host consoles through the seat
  proxy](#pool-host-consoles-through-the-seat-proxy)).
- **Arbiter seats.** A topic whose `topicModels` entry (owner profile) or
  console profile sets `"separateSeat": true` never shares a slot with
  another session active in the last five hours, when a free slot exists:
  - a fresh session takes the least used free slot;
  - a resumed SDK session whose slot gained another active session is offered a
    `separate` move (no console to restart, at most every 15 minutes).

  This spreads the 5-hour use of an arbiter and its caller over different
  seats.
- **Limit costs.** `account-pool.py limit-waste POOL [--day YYYY-MM-DD]
  [--threshold 0.05]` counts, from records only and with no model call:
  - limit hits per slot and window;
  - refusals found in transcripts;
  - the tokens the next answered request had to send or cache again;
  - the day's total and their share;
  - moves by reason.
- **Idle slots.** `account-pool.py refresh-idle POOL`, run by a user timer
  every two minutes, keeps slots used only through the seat proxy logged in.
  - It acts only when a slot's login expires within five minutes, or has
    expired: Claude Code refreshes a login only inside that window.
  - It then runs one minimal haiku request in that slot, with no hooks, no
    tools and no MCP servers, and Claude Code refreshes its own login first.
  - The cost is one tiny request per idle slot per token lifetime (hours).
    Slots that consoles use are refreshed by their own work and are skipped.
  - Only the expiry time is read. A slot with no readable login is reported
    as `no_login` and left alone.
  - The proxy skips a token only in its last minute.
  - Exit 1 means a due slot stayed unrefreshed.
- **Usage observations.** The SDK worker forwards each provider
  `rate_limit_event`: window, status, utilization and reset. A resident
  console's status line reports the same windows on every refresh; with a
  pool, the status-line command records them for the slot whose
  configuration directory the console runs in, also between Gateway turns.
  The console forwarder records every typed refusal (`rate_limit_info` with
  `status: rejected` and a reset) in the console transcript for that slot,
  including refusals while a native goal continues without a Gateway turn.
  A rejection with a known reset excludes the slot until that reset.
- **Usage-limit menu.** Claude Code's menu changes its options with the plan,
  account role and an armed auto-resume (`Stop`, `Stop and wait for limit to
  reset`, `Wait here, then continue automatically …`, `Don’t continue
  automatically`, `Ask your admin for more usage`, usage-credit and upgrade
  options). The adapter recognizes it by its header, any known option and
  its `Enter to confirm · Esc to cancel` footer. A new original is then kept
  `not_submitted` (`console_quota_menu`); any other selection dialog is
  `not_submitted` too, never uncertain. Before a move the adapter selects
  the menu's stop option, so no auto-resume stays armed, and requires an
  empty composer. A refusal text with a date (`resets Dec 7, 1am (UTC)`)
  resolves to that date.
- **Failover.** Off by default. With `"failover": true`, a resumed session
  whose slot is limited, expired or logged out is offered the slot chosen by
  the broker's [quota decision](#quota-decision). The worker checks that Gateway's retained scope belongs to
  the pinned slot. The broker then copies the transcript
  `projects/<workspace>/<session>.jsonl` and the session directory
  (subagents) into the target slot, verifies the copy, moves the pin and
  records a transition. The same native session resumes with `--resume` on
  the new slot. The original copy stays in place until
  [it is surplus](#copies-left-by-moves). A diverged target copy
  that cannot have a writer (the pin is on the origin, nobody holds it open,
  nothing wrote it for 10 minutes: a copy left by a process cut mid-line) is
  set aside as `<session>.jsonl.diverged-<UTC stamp>`, never deleted, and the
  move goes on. A diverged copy that may still have a writer, a missing
  transcript or a raced pin leave everything unchanged and retain the input
  as `not_submitted`.
- **Console restart after a pool move.** The broker records Gateway's previous
  scope in the transaction that advances the session pin after verifying the
  transcript copy. The receipt follows consecutive moves and matches only
  the latest transition, exact worker profile and current slot. Legacy moves can
  still be proved by the same native session's latest transition and an exact
  transcript prefix, while the slot it left keeps its copy
  ([below](#copies-left-by-moves)).
- **Console quota countdown.** When the pool offers another verified slot,
  the adapter can cancel the retry countdown on the exact owned console.
  It requires an empty composer, the quota-only footer, and no reported
  foreground or background work. It confirms the countdown ended before
  stopping the old console. A busy or ambiguous console keeps the original
  queued until it can move safely.
- **Input safety.** The pool decides only where the next admitted input runs.
  Gateway's existing quota boundary and resume rules decide whether to
  continue. An input with an uncertain effect is never replayed. No goal is
  paused, resumed or cleared by the pool, and the pool never issues a global
  Stop.
- **Recovering a retired quota turn.** Gateway records a terminal quota
  receipt for the selected Claude session when the original and every
  submitted correction have native acceptance receipts. It can then admit a
  different retained original without replaying the old turn. An operator
  can reconcile an existing terminal broker journal through
  `input reconcile-claude-sdk-quota INSTRUCTION` or
  `input reconcile-claude-console-quota INSTRUCTION`.

## Floating above the floor

Every slot should keep more than 20% headroom (`FLOAT_FLOOR`) in its tightest
observed window (five-hour, weekly and the weekly per-model windows). The pool
spends the reserve below the floor only when no slot is above it, and then
still the slot with the most headroom first. Hitting a limit in the middle of
a turn throws away the tokens of that turn; staying above the floor leaves
room for the turns and subagents already running.

**Projection.** A slot's projected headroom is its current headroom minus
what its observed burn would use ahead: five minutes for a proxied session
(it can move again at its next request), twenty for a console (it moves at
turn boundaries). The burn is the slot's fastest window's rate from
consecutive observations at least a minute apart; the slot's burn already
contains every session and subagent on it. Each subagent of the session being
placed adds a tenth of that burn (`SUBAGENT_SCALE`): the proxy counts the
distinct `x-claude-code-agent-id` values the session sent in the last ten
minutes, the console worker counts its active subagents. Burn samples are
kept one per minute per window (the latest reading in the minute updates
it), so the proxy's per-request readings never crowd out the rate.

**Selection (seat proxy, per request).**

1. A new session, or one whose slot was refused, takes a slot above the
   floor with fewer than `perSlot` active sessions, then any slot above the
   floor, then the ranking (most headroom).
2. A session whose pinned slot is above the floor stays: no move for
   headroom alone, so the prompt cache stays warm.
3. A session whose pinned slot is projected at or below the floor moves at
   its next request (`floor`) to the slot above the floor with the most
   projected headroom (uncrowded first), if that slot has at least 5 points
   (`RESERVE_STEP`) more.
4. When no slot is above the floor (the reserve), a session moves
   (`reserve`) only to a slot with at least 5 more points, so two slots near
   the floor never trade a session back and forth.
5. A session the loop guard judged stuck or repeating (the
   [pool breaker](#pool-breaker)) keeps its seat below the floor and is not
   moved: that is how a runaway session would burn the pool seat by seat. A
   valid loop floats like any session. A human message, a progress verdict
   or the owner's release lets a stuck session float again.

The request that triggers a move is the one sent to the new seat, so the
running turn continues there. Its earlier requests were complete answers;
Claude Code sends the whole conversation with every request, so the next seat
needs nothing from the previous one. All six team slots on the pool host
belong to one provider organization, so a move between them keeps the prompt
cache (measured above in [Stickiness and prompt
cache](#stickiness-and-prompt-cache)); a move to the seat of another
organization rewrites the conversation suffix into the cache once.

**Consoles on slot directories.** A fresh session takes the slot with the
most projected headroom. Their early move (`proactiveMoves`) uses the same
20% floor but still restarts the console and so waits for an idle console.

**Journal.** `rotation.sqlite3` keeps a `journal` table
(`claude-pool-journal/v1`, 30 days) with slot names, session keys and
numbers only:

| Kind | Recorded when |
|---|---|
| `floor` | a proxied session left a slot projected at or below the floor |
| `reserve` | a proxied session moved within the reserve |
| `limit` | a proxied session moved because its slot refused (429, 401) or ran out |
| `reserve_entered` | every usable slot is at or below the floor (current headroom) |
| `reserve_left` | a slot is above the floor again |
| `adopted_by_proxy` | a pinned session's history was copied into a proxied body directory |

Moves carry `originHeadroom`, `targetHeadroom`, `agents` and `floor`;
reserve changes carry each slot's headroom. Each move is also a
`transitions` row (reason `floor`, `reserve` or `lease`).
`account-pool.py journal POOL [--after ID]` prints the entries, and `report`
adds `floor` (`percent`, `reserve`, `reserveSince`, `aboveFloor`) and
`recentJournal`.

**Reserve alert.** Entering the reserve opens one pool alert (key `pool`,
tier `reserve`, severity `error`, `problem_code: rate_limited`) with each
slot's headroom; leaving it resolves the alert. It is a breaker alert record,
so the existing drain forwards it as a `daimon-alerts/v1` incident
(`operation_id` `claude-pool__pool`) to the daimon report of the configured
`receiving_scope`, from where the heartbeat Reports lane brings it to the
integrating (general) conversation once that lane reads the report (see
[Delivery to the integrating conversation](#delivery-to-the-integrating-conversation)).
No alert is raised while any slot is
above the floor. The check runs with every usage reading, every lease and
selection, and on the `refresh-idle` timer (a window reset ends the reserve
without traffic).

## Quota decision

The broker owns the binding between a native session and a slot. When the
pinned slot cannot serve a session, the broker records one versioned decision
(`claude-pool-decision/v1`) in `rotation.sqlite3`. Gateway's failover probe,
the resident console worker and the SDK worker all consume that decision.

- **Fields.** `revision` (per session, increasing), `pinned` and
  `pinnedState` (`limited`, `expired`, `invalid_login`, `unknown_slot`),
  `action` (`transfer`, `wait` or `failover_off`), `target` and `verify`
  for a transfer, `resetsAt` for a wait, and `candidates` with a verdict per
  slot. The decision holds slot names only. A usable pinned slot gives
  `continue` and records nothing.
- **Candidates.** Slots are tried in rank order until one is usable or all are
  exhausted. Slots with a provider reading from the last 15 minutes come
  first. Each candidate is checked for expiry, a recorded limit or no
  headroom, and its login. Verdicts are `viable`, `unverified`,
  `invalid_login`, `limited` and `expired`.
- **Unknown readings.** A slot with no recent reading counts as unknown, not
  free. It is chosen only when no verified slot is usable, and the decision
  then says `verify: true`.
- **Gateway verification.** Gateway's probe (`--observe-failover`) reads
  `/usage` on each chosen slot and records the reading for that slot. A slot
  without room in both windows is excluded, and the next decision chooses
  again. This repeats for at most seven slots within the probe's bound.
  Gateway claims the continuation only for a `transfer` decision whose target
  is the slot it verified.
- **Conditional commit.** A move commits only while its decision is the
  latest one for the session and points at the same target. Otherwise the
  input stays `not_submitted` (`claude_pool_decision_changed`) and the next
  turn decides again.
- **Wait.** When every other slot is limited or expired, the decision waits for
  the earliest known reset. Gateway's ordinary reset continuation applies.

## Transfer journal

Every decided move is recorded in the `transfers` table before the writer
retires. The row then advances through these steps:

| Step | Meaning |
|---|---|
| `decided` | Recorded before the console's usage menu, countdown or process is touched. |
| `writer_retired` | The resident console was stopped. |
| `committed` | The transcript was copied and verified, and the pin moved, in one host transaction. A `transitions` row is written in the same transaction. |
| `resumed` | The session was selected again on its new slot. |
| `refused` | The move did not commit, with the reason. Examples: `console_writer_busy`, `claude_continuation_history_unverified`. |
| `interrupted` | A crash left the row at `decided` or `writer_retired`, the step kept in `detail`. |

The pin and `committed` change together, so a crash before that point leaves
the origin slot as the session's history. The next decision closes the stale
row as `interrupted` and starts the move again. A crash after the commit is
recovered by the existing console-handoff proof. The next turn restarts on the
new slot without a second transition.

`report` lists `recentTransfers` by slot name. The acceptance rehearsal
(`adapters/claude/account-switch-rehearsal-test.py`) covers these cases:

- five-hour and weekly limits;
- the newest usage menu and an armed countdown;
- an invalid candidate and an unknown reading;
- the last free slot, then a wait;
- a crash at each step;
- a stale decision;
- a pre-work refusal against an already accepted effect.

## Copies left by moves

Each move copies the whole history, so the slots a session has left keep old
copies of it. `account-pool.py remove-copies POOL [--dry-run]` removes them and
prints how many files and bytes, and what it left and why. Of every file of a
session (its transcript and its session directory) two copies stay: the one in
the pinned slot and the longest. Another goes only when it is byte for byte
the beginning of the longest, nothing wrote it for a day and nobody holds it
open (Claude Code may open its transcript only to write, so this last one
proves little; the pin and the quiet day are what protect). What stays and why
is counted in `left`:

| | |
|---|---|
| `unpinned` | the session has no transcript in its pinned slot: all of it is left |
| `differs`, `recent`, `open` | as above |
| `same_file` | one file under two names, as a directory mounted in two slots |
| `mode` | not a private regular file, as one that others can read |
| `changed`, `moving` | it changed after the comparison, or a move is under way |

A `.diverged-` copy, a link and whatever is not of a session with a pin are
never touched.

**Paths that the history names.** Claude Code writes full paths of the slot of
then in the history, and a move does not change them. `tool-results` are named
that way when an output is too long, so they are never removed. After a
compaction the history can also name the full transcript ("read the full
transcript at ..."), and a subagent's is named the same way: that copy may be
gone. The same file is then in the slot that serves the session, under the
same path from `projects/` on (`$CLAUDE_CONFIG_DIR/projects/...`).

It cannot cross a move. A move copies the history and changes the pin in one
host transaction; the last check and the removal run in that same transaction.
There, the pin and the files must still be the ones compared (`changed`), and
the session's latest transfer must not be `decided`, `writer_retired` or
`committed` (`moving`): such a session waits for a later run. A pool that is
busy for ten seconds ends the run with `"stopped": "busy"`, and the next one
does the rest; an error in writing the pool ends it too, with exit 1. Each session
with a removal has one `copies_removed` entry in the pool journal.

**Who else reads these files.** The seat choice, the workers, the new core and
a daimon's tools read the pinned slot. The memory harvest and the capture of
the paired conversation (DMK), the move of a Topic and `limit-waste` look for
the session's id in every slot and take the newest or the longest copy, or all.
Only two read the copy in a slot that was left: the proof of a legacy move
above, and the first start of a console through the seat proxy, which adopts
the transcript the console last ran. Old-engine moves leave a receipt, so the
first matters only to a session that the new core moved and that goes back to an
old-engine console: its next move is refused. The second keeps the input
`not_submitted` (`claude_continuation_history_unverified`).
Neither way back is in use; for one, copy the pinned slot's files there first.

[`deploy/claude-pool/`](../deploy/claude-pool/) has an example service and daily
timer. Nothing installs them. Start with `--dry-run`.

## Account owner

Claude Code 2.1.346 records which login started a session: a
`session-owner` record (`accountUuid`, `organizationUuid`) in its
transcript. An interactive console that resumes the session under another
login stops at a dialog ("This session belongs to another account": Exit,
Change login, Copy to … and continue). The pool never sends a console there.

Before any rule chooses a slot for a resumed console session, the broker
reads the transcript's latest `session-owner` record and the login each slot's
profile names (`.claude.json` `oauthAccount.accountUuid`, never a credential
file):

| Owner | Selection |
|---|---|
| No record, the transcript read to its end (or no transcript) | Unchanged. |
| A slot's login | The session runs on that slot. When it is pinned elsewhere, the offer is an `owner` move by the ordinary verified transfer (`hand_off`, `export_session`: the current copy is exported, a divergent copy on the owner's slot is set aside). |
| A slot's login, slot limited, expired or logged out | `claude_owner_subscription_unavailable` with `resetsAt`: an ordinary quota wait. It never goes to another slot. |
| Unknown: the transcript cannot be read, a `session-owner` record is damaged, or no slot matched and a slot's login cannot be read | The pin is kept and nothing moves (journal `owner_unknown`, at most hourly). Unknown is not absent. |
| A login in no slot | `console_account_owner_dialog` at once (journal `owner_outside_pool`). The exit is `/new`, or adding that login to the pool. |

This holds for every rule that picks a slot: the pin, quota decisions and
early (headroom) moves. When the owner is known but the move to
its slot is not allowed now (`failover` off, or a turn that cannot move a
console), the original is held with `claude_owner_move_unavailable`
(journal `owner_move_held`); it never runs on another slot. Agent SDK
sessions (`sdk`) are not affected by the owner rule: they show no dialog.

A refusal that Claude reported without a reset time (`usage` `rejected`, no
`resetsAt`) counts for `UNDATED_REJECTION_SECONDS` (one hour) after it was
observed; the owner's wait names that time as `recheckAt`: a next check,
not a promised recovery. Held originals are
redelivered on their own schedule and select again without any model call,
so the wait ends by itself; a slot still refusing is observed again by its
next turn.

**What the provider says.** The Agent SDK worker, the core's adapter,
`pool-call` and the seat proxy hand the broker each reading as it came
(Claude's whole `rate_limit_info`, or the status and headers of an answer), and
`observe` alone decides what it means (`provider_reading`): the plan's windows,
and whether the plan refused. What a reading says of paid use, beyond the plan,
is no refusal of the plan and is not recorded. The core's adapter keeps the rule
it had for its own sessions: `isUsingOverage` takes the seat out.

`pool-call` sends a request to a second slot only when the call did no work (no
answer of the model, no tokens counted, and a result that came) and the plan
refused it or the slot is logged out.

### One gate for every move

Every move commits only through `move_gate`, in `hand_off`. It checks all of:

- **target usable**: not expired or draining, not limited, with headroom,
  its login valid (`claude_pinned_subscription_unavailable`);
- **history proven**: the transcript on the pinned slot is present (missing is
  not proven; `claude_continuation_history_unverified`, held);
- **owner** (console sessions): the latest `session-owner` of the transcript
  the session runs on is the target slot's login or absent, read by the same `session_owner` the selection
  uses (`console_account_owner_dialog`);
- **writer gone** (console sessions): the worker observed the console's
  process end before anything is exported (`observed_stop`, shared by slot
  moves and seat proxy adoption; workspace moves ask the same evidence in
  `relocate_history`, below). Only positive evidence
  counts: tmux does not answer, systemd answers that the unit is inactive,
  failed or not loaded and its cgroup holds no process (`unit_ended`), and
  `pgrep` finds no process of this user running Claude on the session (which
  also covers a console outside its unit). No answer from systemd, an active
  or deactivating unit or any live process is `console_stop_unconfirmed`:
  held, nothing moves, the pin stays, and every automatic redelivery of the
  original tries again.

The kinds of move are `quota`, `expired`, `auth`, `headroom`, `separate` and
`owner`. Ordinary selection never chooses an unusable target either: a new
session, a quota move or an owner move skips a slot that is expired, past
its `drainingAt`, limited, or refused without a reset time (for an hour),
console and Agent SDK alike. A live pin on a draining slot keeps running
until it expires, as before.

Owner continuations (`continuations` in the pool file) are retired: nothing
chooses by them. An entry still in a pool file does not invalidate it; it is
ignored and journaled once as `pool_configuration_leftover`. Remove it.

### One guard before moving history

A console worker moves a session's history to another directory only through
`relocate_history`: a settled workspace move and a turn that carries one both
go through it. It adds one check to the directory move and changes nothing
else in it: before the first file of the batch is touched, whenever there is
a previous console (one not recorded as started in the new directory), that
console's end must be observed with `writer_ended`, the same positive
evidence as above. tmux not answering is not proof. Not proven: nothing is
touched, the settle refuses (`effects: false` by construction) and a turn is
held, both with `console_stop_unconfirmed`. The message stays held and
visible with its reason, and every automatic redelivery checks again. If the
previous console never ends, the notice says so and names the human exits:
an operator stops it, or /new starts a fresh conversation. After the check,
`relocate_everywhere` runs unchanged to its end. A console already started
in the new directory is no previous console, so a copy kept from an earlier
finished move holds no turn.

The directory move itself (`relocate_transcript`, `relocate_everywhere`,
their conflict rules and the settle's `effects`) is the one the installed
Gateway runs. Its remaining windows (a writer appearing between two files of
one batch, two session directories with different subagent histories, a
partial move, an abort that hides a subagent directory only the new
directory holds) are tracked in #1909.

The console worker recognises the dialog only by its literal text, as the
last thing on screen in two consecutive captures with no live prompt below
it. It then fails the turn at once with `console_account_owner_dialog`, the
screen kept in `last-screen.txt`, and never presses a key in it. The Topic
failure alert names the exits.

When a move ends on the slot Gateway last saw (a
move Gateway never received), the worker reports no transition: from = to
is not a move.

## Pool breaker

A runaway session must never burn the whole pool seat by seat. The breaker
is part of the broker (`account-pool.py`) and the seat proxy. It does not
depend on the model, a Stop event or any console hook. It counts per native
session (the seat proxy's key is `<body>:<native session>`) from what the
pool itself sees. Big tasks are legitimate: volume and spend only raise
alerts. Two rules act on a session:

1. **No seat move for a stuck loop.** Long automatic work is legitimate: a
   session in a valid loop (an active goal that progresses, tool results that
   do not repeat) rotates like any session, so every seat stays above the
   floor. Only a session the console's loop guard judged stuck or repeating
   since its last human message keeps its seat (see
   [Loop verdicts](#loop-verdicts)). With `"loopAware": false` in the
   `breaker` object the older rule applies instead: a session is automatic
   after `continuations` (3) consecutive automatic continuations or `turns`
   (8) turns since the last human message. Its current seat keeps serving
   every request. It is never moved to another seat: a limit move, a broker
   `handoff`, an early (headroom or separate) move and a proxy `moved`
   lease are all refused. When a move is refused, a `failover` alert opens
   and the session waits for its own seat:
   - the broker's `select` returns `claude_pinned_subscription_unavailable`
     with the seat's `resetsAt` and `failoverRefused`, so Gateway's
     ordinary reset wait applies;
   - the seat proxy answers `429` with `claude_pool_failover_refused` and
     the seat's reset. It names no window of the plan, so Claude Code asks
     again for some minutes and then shows those words.

   A fresh human message in the session, a later progress verdict, or the
   owner's release allows the move again. An optional early move is simply
   skipped.
2. **Velocity hold.** More than `perMinute` (60) model requests in a minute
   holds the session. This also catches loops inside one turn, where no Stop
   event fires. The proxy answers `403 permission_error` with
   `claude_pool_session_held: velocity`, and Claude Code does not retry. A
   fresh human message or the owner's release ends the hold. This is the only
   rule that refuses requests on the current seat.

### Loop verdicts

The loop guard (`human-waiting-hook.py`, `console-hook.py`) tells the pool
what it judged about a session; the latest verdict counts until the next
human message or the owner's release:

- **stuck**: a goal paused for repeating near-identical replies
  (`goal_repeating`), a decider's loop verdict (`goal_loop`,
  `tool_loop_stop`), the same tool failure coming back three times in a row
  (`tool_loop_feedback`, before any stop), or the repetition guard's velocity
  breaker (`velocity`);
- **valid**: the decider saw progress (`decider_progress`).

A pooled console's hook writes its pool directly (`account-pool.py
loop-verdict POOL KEY stuck|valid [DECISION]` does the same by hand). A
seat-proxied console sends `POST /daimon/loop-verdict` (`session`,
`verdict`, `decision`; nothing else) over its body channel, and the proxy
keys it `<body>:<session>`. A session nobody judged stuck rotates; the
velocity hold stays the backstop for loops the guard never judged. `report`
lists `stuckSessions`.

### Alerts

| Tier | Severity | Opens when | Resolves |
|---|---|---|---|
| `spend` | warning | `alertRequests` (60) requests or `alertTokens` (5,000,000) weighted tokens in the `alertWindow` (600 s), counted from the end of the `humanGrace` (900 s) after the last human message; never within that grace | by itself when the window falls below half of both (`fell_back`) or while the last human message is within the grace (`human_recent`), or on a human message |
| `volume` | error | `requests` (300) requests or `tokens` (25,000,000) weighted tokens since the last human message | human message or owner release |
| `failover` | error | a seat move of a stuck session was refused | human message or owner release |
| `hold` | error | the velocity hold | human message or owner release |

The `humanGrace` keeps the turn a human just asked for, subagents included,
from raising a spend alert: within the grace the tier never opens, and an
open one resolves with `human_recent`. After the grace the window counts
from `max(now - alertWindow, human message + humanGrace)`, so the burst
right after the human message is never counted later. The `volume` tier,
the velocity hold and seat pinning do not use the grace.

Weighted tokens count input, cache writes and output in full, and cache reads
at one tenth. Each tier has at most one open alert per session. Every bound
can be set in the pool file's optional `breaker` object, for example
`{"breaker": {"turns": 12, "perMinute": 90}}`. Keys that are not given keep
the defaults. An older release refuses a pool file with `breaker` or
`breakerAlerts`.

The owner's command is `account-pool.py release POOL KEY`, where KEY is the
native session UUID or `<body>:<native session>`. `report` lists
`heldSessions`, `openBreakerAlerts` and the effective `breaker` bounds.

### Delivery to the integrating conversation

Alerts are durable rows in `rotation.sqlite3` (`breaker_alerts`).
`breaker-alerts POOL [--after ID] [--producer-id … --receiving-scope …
--resource-ref …]` prints them, each with its `daimon-alerts/v1`
`IncidentInput`:

- one incident per session, tier and opening, with revision 1 `open` and
  revision 2 `resolved`;
- phase `claude-pool-<tier>`, `problem_code: rate_limited`;
- `operation_id` `claude-pool_<body>_<session>` (an empty body for a
  broker session).

**Drain.** With `"breakerAlerts": "<private producer configuration>"` in the
pool file, the existing pool-host timer `account-pool.py refresh-idle`
forwards new records through the existing incident upsert client
(`scripts/goal_recovery_alerts.py publish`). The configuration is the Alerts
client settings plus `producer_id`, `receiving_scope` and
`resource_ref`. `account-pool.py breaker-drain POOL` does the same once.

- The cursor advances only past an accepted incident.
- Incident ids and revisions are deterministic, so a replay is idempotent.
- A resolution is a resolved revision, which the receiver never announces.

**Audience.** No tier is `critical` and `rate_limited` is not a human-action
code, so the Alerts receiver hands these incidents to the daimon, never to
the human. They appear in the receiving body's daimon report
(`daimon-report-SELECTION.json`, see [alerts](alerts.md)). Set `receiving_scope` to the scope of the body that
runs the session.

The report reaches the being's attention through Gateway's heartbeat
`reports` lane. That lane is paused by default and reads only owner-listed
report paths, so the owner adds this report path and resumes the lane. A
direct turn addressed to the integrating (general) conversation for each
incident is not implemented; it needs a Gateway change.

**Body-side context.** The pool host keeps no conversation content. The body's
Alerts receiver attaches a `session_brief` to its daimon report for breaker
incidents about its own sessions. It is configured with
`[alerts.session_briefs]` `body` and `configuration_directories`, and
read from the body's own Claude transcripts (`alerts/brief.py`).
The brief holds:

- the last three assistant replies (trimmed);
- the open native goal condition;
- the number of failed tool results, how often the same one repeated, and the
  last one (trimmed);
- the workspace's changed files and last three commits.

It is computed once per incident.

### Human and automatic turns

**Broker.** Workers pass Gateway's explicit `humanOriginal` marker to
`select`. `true` clears the session. `false` counts an automatic turn and
reads the native transcript on the pool host for continuations, requests and
tokens since the last reset. A caller that passes no marker leaves the
breaker out of the selection.

**Seat proxy.** The proxy reads each `/v1/messages` request in memory and
keeps only a kind, hashes and counts:

- a subagent's request (`x-claude-code-agent-id`) continues its parent's
  turn. Compaction and auxiliary requests are not counted;
- a last user message with a `tool_result` continues the running turn;
- `Stop hook feedback`, `Stop hook blocking error` (also native `/goal`
  continuations) and `[Gateway goal, round N]` are continuations;
  `<task-notification>` or an empty prompt is automatic;
- any other typed text is a candidate human turn. It counts as human only
  when its body declared it human. The console worker sends Gateway's
  `humanOriginal` for every original and correction it pastes, as
  `POST /daimon/turn-origin` `{session, textSha256, origin}` over the
  body's own proxy channel. Peer messages and session requests are declared
  `automatic`. An undeclared typed turn counts as automatic. A body whose
  proxy entry sets `"humanSignal": "heuristic"` explicitly falls back to
  the text: a typed turn without an `automatic` declaration counts as human.
  The proxy matches the declared hash against the whole last message and
  against each typed message and text block that starts the turn (the user
  messages after the last answer, up to a tool result). The `system` messages
  that Claude Code puts after a typed prompt are left out. Claude Code adds
  its own plain text next to a typed prompt, such as "The date has
  changed..." on the first prompt of a new day. Without this match a
  declared human prompt would count as automatic;
- a turn start counts once per hash of message count and text, so a retried
  request is the same turn.

**Never moved.** A caller whose text must not reach a second account asks for
it itself, for example a reader of recovered memory:

- first `GET /daimon/never-moved` on its socket: 204 means that this proxy keeps
  what follows. A proxy that does not know it answers 403
  (`seat_proxy_inference_only`) and would move the request: send it nothing;
- then the header `x-daimon-never-moved: 1` on every request (Claude Code:
  `ANTHROPIC_CUSTOM_HEADERS="x-daimon-never-moved: 1"`). Another value, or no
  session identity, is refused with 400;
- its session stays on the seat it began on. The provider's first 429 (quota or
  overload) comes back as it is, and no other seat gets the request, nor what
  Claude Code sends again by itself. While that seat cannot serve, the answer is
  the proxy's own `claude_pool_failover_refused: never_moved`: 429 with the
  reset, or 529 where none is known (its login, for example). It opens no alert.

**Rollout.** Update the bodies' console workers before the proxy, or set
`"humanSignal": "heuristic"` for a body until its worker declares turns.
Otherwise a body that declares nothing never has a human turn: its sessions
cannot change seats and only the owner can release a velocity hold.

**Limits.**

- The declaration matches the hash of the pasted text, with
  `<system-reminder>` blocks and outer whitespace removed. A text that Claude
  Code changes before sending would count as automatic.
- A human typing directly into an attached console is not declared, so it
  counts as automatic for a declaring body.
- Requests without a session header are not guarded.
- Pool-host consoles that do not use the proxy are checked at their next
  Gateway turn, not per request: there is no per-request velocity hold for
  them.

## Pool file

Private (`0600`, owner only), at most 32 slots:

```json
{
  "binary": "/home/<user>/.local/share/claude/versions/<version>",
  "stateDirectory": "/home/<user>/.local/state/claude-altermundi/rotation",
  "failover": false,
  "accounts": [
    {"slot": "ai001", "email": "<account>", "configurationDirectory": "<private slot dir>/config"},
    {"slot": "ai002", "email": "<account>", "configurationDirectory": "<private slot dir>/config",
     "drainingAt": 1798000000, "expiresAt": 1798600000}
  ]
}
```

`email` exists only to verify that the slot's login is the expected account.
It stays in this private file. An unnamed account is reported as
`slot-<position>`. A leftover `continuations` entry (retired owner-selected
moves) is ignored and journaled once; it no longer moves anything.

The SDK owner profile selects the pool with `"accountPoolFile": "<path>"`
next to its `subscriptionEmail`.

## Per-slot report

```sh
python3 -B adapters/claude/account-pool.py report "$pool_file"           # usage only
python3 -B adapters/claude/account-pool.py report "$pool_file" --verify  # also checks each login
```

For each slot the report gives `state` (`available`, `limited`,
`draining`, `expired`, and with `--verify` `login_required`), the observed windows with utilization and reset,
`headroom`, pinned and active sessions, turns and `limitedUntil`. It also
lists recent transitions by slot name. With `--verify`, `login` is
`valid`, `missing` or `other_account`, and `plan` is the subscription
type. The report contains no account names, paths or credential data.

`loginEnd` is the slot login's own end, read from the date Claude Code keeps
in the slot's `.credentials.json` (`claudeAiOauth.refreshTokenExpiresAt`,
never the token): `state` (`ok`, `ending`, `ended` or `unreadable`), `endsAt`,
`earliestEndAt` and `daysLeft` until the earliest end. A slot whose login
ended reports `login_required`. See [Login end](#login-end).

When a canonical profile exists, each slot also has `profile` (`in_sync` or
`drift`) and, on drift, `profileDrift`: the item names that differ, such as
`settings.json`, `plugins/cache/<market>/<plugin>`, or `extra:<name>` for an
account-local source (`CLAUDE.md`, `agents`, `commands`, `hooks`,
`output-styles`, `.mcp.json`, a local `skills/<name>`, or `mcpServers` in
the account record). `profileConsistent` is false when any slot drifted.

## Canonical slot profile

One private directory, `claude-profile` beside the pool file (or the pool's
optional absolute `profileDirectory`), holds the account-independent profile:
`settings.json`, `plugins/installed_plugins.json`,
`plugins/known_marketplaces.json`, the installed plugin versions under
`plugins/cache` and the marketplaces under `plugins/marketplaces`.

```sh
python3 -B adapters/claude/account-pool.py sync-profile "$pool_file" --seed "$known_good_slot_config"  # once
python3 -B adapters/claude/account-pool.py sync-profile "$pool_file"
```

`sync-profile` copies that profile into every enrolled slot and every
prepared slot directory beside the pool file, rewriting recorded plugin paths
to the slot. It never reads or writes `.credentials.json`, the account record
`.claude.json`, history or the provider-synced organization skills and
plugins (`skills/synced`, `plugins/synced`), which are the same for every
seat of one organization. A changed plugin version is swapped in whole.
Account-local sources listed above are moved to `.profile-quarantine/` in the
slot, not deleted. It prints slot and item names only. `prepare-slot` and
`enroll` apply the profile to the new slot themselves.

The resident console also passes the canonical `enabledPlugins` in its own
`--settings`, with any other plugin a slot enables switched off, so a drifted
slot cannot add a plugin before the next sync. SDK turns already load no
account settings (`settingSources: []`).

## Adding a plan

A human with the new plan's login does this once. The credential is created
directly in the new slot directory on ITACA and never travels.

1. Prepare an empty private slot (choose the next free name):

   ```sh
   python3 -B adapters/claude/account-pool.py prepare-slot "$pool_file" ai008
   ```

   This prints the slot's new `configurationDirectory` (`0700`).

2. Log in once inside that directory, as the Gateway user on ITACA:

   ```sh
   CLAUDE_CONFIG_DIR="$slot_config" claude auth login --claudeai
   ```

   - **Human at a terminal on ITACA:** open the printed URL, sign in with the
     new plan, and paste the code back into the same terminal.
   - **Human on a phone or another machine:** the operator runs the command
     in a private tmux pane on ITACA and sends only the login URL. The human
     signs in and returns the one-time code through a purpose-bound
     **secure-drop**. The operator loads the dropped code into the pane with
     `tmux load-buffer <drop-file> && tmux paste-buffer` without printing it,
     then deletes the drop. Never put the code in a chat, log, issue or
     commit.

3. Check the login without printing it, then enroll the slot:

   ```sh
   CLAUDE_CONFIG_DIR="$slot_config" claude auth status >/dev/null && echo logged-in
   python3 -B adapters/claude/account-pool.py enroll "$pool_file" ai008 "$slot_config"
   ```

   `enroll` reads the account from `claude auth status` and appends it to the
   private pool file atomically. It prints only the slot, `enrolled` and the
   plan type. It refuses a slot without a first-party login, or an account or
   directory that is already enrolled.

4. Confirm with `report --verify`. New fresh sessions start using the slot
   at once. Workers need no restart.

To retire a plan, set `drainingAt` (no new sessions) and later `expiresAt`
(no further turns) on its entry. With failover on, its pinned sessions then
move at their next turn. Do not delete a slot directory while sessions are
pinned to it.

## Login end

A slot's login lasts 30 days from the sign-in. Access refreshes (every few
hours, by Claude Code itself or `refresh-idle`) do not move that date; only a
person signing in again does. Claude Code 2.1.354 states it as a window, for
example "this sign-in ends between 2026-12-30 and 2027-01-02 ... Renewing it
does not move those dates", where the later date is the stored
`refreshTokenExpiresAt`; the pool counts from the earlier one, three days
before it.

**Incident.** Five days before a slot's earliest end the pool opens one
incident for that slot (key `pool-login-<slot>`, tier `login`): a breaker
alert record that the existing drain on the `refresh-idle` timer forwards as
a `daimon-alerts/v1` incident with phase `claude-pool-login`, `problem_code:
authentication_failed` (a human-action code: the paired human is told, since
only a person can sign in) and `operation_id` `claude-pool__pool-login-<slot>`.
Its summary names the slot, both dates and the days left; its action says
what the person does ([Login renewal](#login-renewal)).

- Revision 1 opens it (`warning`); passing the earliest end raises the same
  incident once as revision 2 (`error`); revision 3 resolves it. Every
  opening is its own incident: its id comes from the opening's durable record
  number, so two openings in the same second never share an id.
- It resolves when the slot's end date moves (a person signed in again), when
  the slot leaves the pool (`expiresAt`) no later than the earliest end, or
  when the slot is removed from the pool file. A slot that is still in the
  pool at its earliest end is warned, even if it leaves before the later date.
- An unreadable date (missing, malformed, or not a finite positive number)
  opens its own incident (the date "cannot be read", never fine), for that
  slot only. An unreadable reading never resolves an open incident of a slot
  that stays, so a file caught mid-write cannot close and reopen it; a slot
  that leaves the pool lets it go.
- If Alerts refuses a record itself (`invalid_request`, a revision or
  provenance conflict, a resolved incident), the drain journals
  `alert_rejected` with the record id, tier and code and goes on with the
  next records; only an unreachable or unauthorized Alerts stops the drain
  for a retry.
- Deterministic: no model call and no Claude Code run; the check reads one
  date per slot on every drain and every `breaker-alerts` read.

**What a conversation sees when its slot's login ends.** The last access
token still works for up to eight hours. After that:

- A seat-proxied session (bodies outside the pool host, pool-host consoles
  through the proxy) moves to another slot at its next request: the proxy
  skips a slot whose access token expires within a minute, and a provider 401
  sends the same request once to the next slot. The conversation goes on.
- A Claude Code process running directly in the slot's directory fails its
  next request: Claude Code says "this login reached its time limit and
  cannot be renewed. Run `claude auth login` to sign in again". The
  transcript stays in the slot; after a renewal in place, or a move to another
  slot, the same session resumes.
- `refresh-idle` reports the slot `still_expiring` and exits 1 on every run.

## Login renewal

A slot whose login ends needs its account owner to sign in again; the person
only signs in and returns the one-time code through a secure drop, as in
[Adding a plan](#adding-a-plan). The supported operator procedure for an
enrolled slot, which must never change the login of a directory that is
serving, is a separate change. Until it lands, renew a slot only after it has
been drained with its own `drainingAt` and `expiresAt` and every consumer of
it has positively finished. Then, in that slot's own directory:

1. Log in once, exactly as step 2 of [Adding a plan](#adding-a-plan).
2. Check the login without printing it:
   `CLAUDE_CONFIG_DIR="$slot_config" claude auth status >/dev/null && echo logged-in`.
   Do **not** run `enroll`: the slot is already enrolled, and `enroll`
   refuses an enrolled directory (`already_enrolled`).
3. Run `report --verify` and require that slot's entry to show
   `"login":"valid"` (same first-party account as enrolled) and a later
   `loginEnd`. Only then put its lifetimes back. Any other `login` value
   (`missing`, `other_account`) leaves the slot drained.

**`claude setup-token` is not a drop-in for pool slots.** It creates a
long-lived token (documented as one year) for the same subscription, with no
per-use billing, but it is used through `CLAUDE_CODE_OAUTH_TOKEN`, not stored
in the slot's `.credentials.json`, which the seat proxy, `refresh-idle`,
`report --verify` and this login check read. Claude Code also limits such a
token to `user:inference` ("env-var and setup-token sessions default to
user:inference only"), so anything that needs the profile, sessions or MCP
scopes of a full login does not work with it, and the variable does not reach
background sessions. Adopting it would be a separate pool change.

## Seat proxy for bodies outside the pool host

`adapters/claude/seat-proxy.py` lets a daimon body in another machine use this
one pool without holding a seat credential. The body runs Claude Code in its
own machine. Its workspace, tools, MCP servers, transcripts and memory stay
there. Claude Code sends its model requests to the proxy with a placeholder
bearer:

```sh
ANTHROPIC_UNIX_SOCKET=/run/seat-proxy/claude.sock ANTHROPIC_BASE_URL=http://localhost \
CLAUDE_CODE_OAUTH_TOKEN=seat-proxy-placeholder-not-a-credential CLAUDE_CODE_SUBSCRIPTION_TYPE=team claude ...
```

`ANTHROPIC_BASE_URL=http://localhost` is required with the socket. Without
it, Claude Code 2.1.325 refuses every request as a connection error.

Claude Code 2.1.332 strips the OAuth and subscription variables from hook
processes but keeps the route. The loop guard's decider
(`human-waiting-hook.py`) therefore supplies the placeholder itself when it
sees exactly this route (the socket and `http://localhost`) with no token;
it never copies or replaces any other token.

For each request, the proxy:

1. asks the broker for a lease (`account-pool.py lease`, key
   `<body>:<native session>`);
2. reads the leased slot's current access token in place on the pool host;
3. replaces the bearer and forwards the request;
4. records the unified rate-limit headers for the slot in `rotation.sqlite3`.

On the body side, the owner profile and the console profile carry
`seatProxy: {socket, subscriptionType}` and the body's own
`configurationDirectory`. They have no `subscriptionEmail` and no
`accountPoolFile`.

### Stickiness and prompt cache

A session keeps its slot while that slot is eligible, unlimited and above
the floor. The proxy never rotates for headroom alone. A new session takes a
slot above the floor, preferring slots with fewer than `perSlot` active
sessions. A slot projected at or below the floor gives its sessions to a slot
above it at their next request ([Floating above the
floor](#floating-above-the-floor)). A refusal before work (429 or 401) moves
the session for that request: the request is sent again on the next slot.

When no slot has quota, the answer
is a 429 as the provider gives for the plan's own limit: rejected, with the
earliest reset and a window of the plan. Claude Code takes a 429 as that only
with a window; it then ends the turn at once and says when it can go on,
instead of asking again for about three minutes. The window is the one the
reset fits (`five_hour` within five hours, else `seven_day`), which need not be
the one that ran out. Where a seat was passed over for the moment only, or no
reset is known, no window is named and Claude Code asks again.

A body that used up its `dailyRequests` met a limit of the proxy and not of the
plan. That 429 names no window, has the reset (00:00 UTC) and
`x-should-retry: false`, so Claude Code ends the turn at once and shows its words
as they are, after "(not your usage limit)". A console then does not arm its
own continuation at the reset, as it does for the plan's limit.

The prompt cache is scoped to the provider organization. Measured on a
disposable VM (one native session, Sonnet):

| Turn | Seat | Cache read | Cache written |
| --- | --- | ---: | ---: |
| 1 (new session) | team seat A | 12,572 | 3,681 |
| 2 | team seat A | 12,881 | 3,389 |
| 3 | team seat A | 16,270 | 16 |
| 4 (forced switch) | team seat B | 16,286 | 16 |
| 5 | team seat B | 16,302 | 21 |
| 7 (forced switch) | seat in another organization | 12,572 | 3,790 |
| 8 | same | 16,362 | 16 |

Moving between seats of the same team organization lost no cache. Moving to
a seat of another organization rewrote the conversation suffix once, then
reads resumed.

### Isolation between bodies

Sharing seats never crosses sessions, conversations or memory between
daimons:

1. **Each body's data stays on its own disk.** Transcripts, sessions and
   memory live only in the body's own configuration directory and disk. That
   directory has no credential and is never shared.
2. **The proxy is stateless per request.** It stores no transcript and logs no
   content: only body, slot, method, path, status and retry flags.
3. **Leases are per body.** The lease key includes the body, so the same
   native session ID from two bodies gives two leases. The proxy forwards only
   `POST /v1/messages` and `/v1/messages/count_tokens`. Account endpoints
   are refused, so a body cannot reach another body's account state through a
   shared seat: files, remote sessions, connectors and profile.
4. **A seat switch moves nothing.** It changes only the lease row. Nothing is
   copied between storages.
5. **Usage rows hold no content.** They carry slot, window, utilization,
   reset, status and time, and lease rows carry body, session ID, slot and
   time.

Proved on two disposable VMs with no network, on the same seat:

- the second body's `--resume` of the first body's session ID answered "No
  conversation found";
- the second body, asked, knew no code word from the first body;
- `GET /v1/sessions`, `/v1/files`, `/v1/code/sessions` and
  `/api/oauth/profile` through its socket gave 403;
- the first body's code word was found only on its own disk, and in no proxy
  log or state, broker database or other body;
- after a forced seat switch, the first body still recalled its code word.

### Channels

- **A virtual machine on the pool host** uses a vsock port. The proxy refuses
  any other context ID before reading. In the guest,
  `seat-proxy.py bridge --listen <socket> --vsock-port <port>` relays a
  private unix socket to that port.
- **A body on another host** (design, not built) uses mutual TLS over the
  private VPN:
  - each body has its own key pair, and its certificate is issued by a private
    CA held on the pool host;
  - the proxy pins each body's certificate fingerprint in its configuration,
    so removing the entry cuts the body off;
  - the body-side bridge relays its private unix socket to that TLS endpoint;
  - the daily request cap and the lease key apply as for a local body;
  - no seat credential and no transcript crosses the VPN, only model requests
    and responses.

### A body with a login of its own for when the pool host is away

`adapters/claude/seat-route.py CONFIG` stands at the socket that the body's
Claude speaks to, between two seat proxies: the forwarded socket of this pool,
and one in the body's own machine whose only account is that body's login.
CONFIG is `{"socket", "pool", "own", "state"}`, whole paths. No credential
passes through it.

- **The pool pays whenever it answers**, a refusal (429, 529, 5xx) included.
  The own login pays only while there is no connection to the pool: nothing
  listens, or the line closes before a byte of answer. Every turn asks the pool
  first, and a long one again 15 minutes after the last try that found nobody.
- **Silence is not absence.** The forward must close its line when its host
  goes away (`ServerAliveInterval=5`, `ServerAliveCountMax=3` with ssh).
- **One request is sent twice in one case**: the pool closed the line before a
  byte of answer. It goes once more, to the own login, with the first line
  closed. The pool's host may have passed it on already, so both may spend.
  `sent_again` counts these.
- **Limit.** What it was told of a turn is in memory. If it restarts in the
  middle of a turn, and the pool goes away before the next request, that request
  counts as automatic for the own login's breaker though a person wrote it. The
  message and its author are not touched. It writes one line as it starts.
- `seat-route.py CONFIG ask` says which one took the last request, and since
  when; it fails if that is not known. It is no proof of payment.

## Pool-host consoles through the seat proxy

A console that runs in a slot directory holds that slot's credential, so it
can change seats only by stopping, copying its transcript and resuming in
another slot, which needs an idle console. Through the seat proxy the same
console changes seats per request and never stops for it. The clean path is
to run the pool host's own consoles like any other body: in one body
directory with no credential, through a local proxy socket.

**Feasibility, as measured.**

- Claude Code keeps no account binding in the session: its transcript and
  session directory are local, and each request carries the whole
  conversation. A forced seat switch kept the native session (disposable VMs,
  [Isolation between bodies](#isolation-between-bodies)).
- The prompt cache is per organization: switching between the team slots
  costs nothing; a switch to the slot of another organization rewrites the
  suffix once.
- `/usage`, account and remote-session endpoints are refused through the
  proxy. Usage windows come from the proxy's rate-limit headers instead of
  the console's status line.
- Subagents run inside the console's process and send their requests through
  the same route, so they follow the session's seat.

**Steps** (pool host owner; one console at a time is fine):

1. **Proxy body.** Add one body to the seat proxy configuration for the pool
   host itself, with a private socket and no `peerUid` (the console runs as
   the proxy's own user):
   `"<host body>": {"socket": "<runtime dir>/seat-proxy/<host body>.sock", "dailyRequests": N}`.
   The proxy reads its configuration at start, so this needs one proxy
   restart. A restart cuts the streams in flight for every proxied body, and
   Claude Code retries those requests; do it when no proxied body is in a
   long answer.
2. **Body directory.** `account-pool.py prepare-slot POOL <host body>` creates
   a private `config` directory beside the pool file with the canonical
   profile, which `sync-profile` keeps in sync. Never log it in and never
   enroll it: it is the body's own directory, like a remote body's.
3. **Console profiles.** In each console profile replace `accountPoolFile`
   and `subscriptionEmail` with `"seatProxy": {"socket": "<that socket>",
   "subscriptionType": "team"}` and set `configurationDirectory` to the body
   directory.
4. **Automatic adoption.** At the console's next turn the worker finds the
   session's history in its former slot (`transcript-path` of the resident
   console):
   - while the console is in use (a turn, a dialog, a draft, an attached
     client, background work or subagents), that turn keeps the former
     route, exactly as before the change. Nothing is stopped;
   - at the first turn that finds it idle, the worker stops the console once,
     copies the transcript and session directory into the body directory
     (only onto an earlier prefix of the same transcript; a diverged copy
     keeps the input `not_submitted` as
     `claude_continuation_history_unverified`), points the forwarder's cursor
     at the copy and resumes the same native session through the proxy.

   `account-pool.py adopt-proxy POOL --body-config DIR --workspace WS --native
   ID` does the same copy by hand, for a session whose console is stopped.
   The slot keeps its copy and the broker's pin is not changed.
5. **Check.** `report` shows the proxied sessions as leases on their slots
   (`activeSessions`), `journal` shows their seat moves, and the console's
   `claude auth status` reports the `oauth_token` route.

**Code Mode does not cross the proxy.** Claude Code (2.1.325 to 2.1.333,
observed 2026-12-10/11 on ITACA) refuses Code Mode through any proxy route:
with `ANTHROPIC_UNIX_SOCKET` a Code Mode session "can't be resumed here"
(reason `entrypoint`), and a fresh session on a loopback
`ANTHROPIC_BASE_URL` starts with ordinary tools ("isn't offered yet through a
gateway or proxy"). This is the product's own gate, not a proxy defect. A
console goes through the proxy only with `"codeMode": false` and a native
session that started with ordinary tools: a session started in Code Mode
keeps it (`session_code_mode`), so it stays on its slot route until its next
fresh native session.

Rollback is the previous profile: the slot still holds the transcript up to
the move, and the body directory holds the rest. Copy the body's transcript
back into the pinned slot (`export_session` semantics: an earlier prefix
only) before selecting the old profile.

## Session-free calls (pool-call)

`adapters/claude/pool-call.py` lets owner components that are not
conversations use the pool for one bounded model call, without reading or
copying any credential: it runs the supported Claude Code client with the
selected slot's configuration directory. Today the only request shape is
`daimon.pool-call.predicates/v1` (evidence plus named predicate questions,
answered as probabilities or refusals) and the only model is
`claude-haiku-5-5`. DMK's sleep triage uses it in place of the earlier
Decisions API key.

The host runs one user service from a release directory, with a private
configuration naming the pool file, a private state directory and one socket
and daily cap per caller:

```json
{"pool": "<private pool file>", "state": "<private state dir>",
 "callers": {"<being>": {"socket": "<runtime dir>/pool-call/<being>.sock", "dailyCap": 200}}}
```

```ini
[Service]
ExecStart=/usr/bin/python3 -B <release>/adapters/claude/pool-call.py serve <config>
Restart=on-failure
```

A local caller connects to its socket directly. A container guest gets only
its own socket through an incus proxy device, for example
`incus config device add <guest> pool-call proxy bind=instance
listen=unix:<guest path> connect=unix:<host socket> uid=<guest uid> gid=<guest gid>
mode=0600`. Incus proxy devices on virtual machines support only NAT mode, so a
VM guest is configured as a vsock caller instead:
`{"vsock": {"cid": <volatile.vsock_id of the VM>, "port": <port>}, "dailyCap": N}`.
The guest connects to host context ID 2 on that port. The service closes
connections from any other context ID before reading them; incus assigns the
ID, and the guest cannot choose it. The service selects a slot with
`account-pool.py select-call` (headroom ranking, no pin), records the
call's usage windows for that slot, and moves to a second slot only when the
first did no work and was refused (quota) or is logged out. After an answer of
the model, counted tokens or no result, a refusal or a failed login is
`provider_error` with completion `unknown`, and nothing is sent again.
`pool-call.py call <socket> < request.json` sends one request by hand.

## Inventory (ITACA, 2026-12-05)

Checked with `claude auth status` per directory. Only the login state and
plan type were read; no credential content was read.

| Slot | Login | Plan type | In the active pool |
| --- | --- | --- | --- |
| ai001 | valid | team | yes |
| ai002 | valid | team | yes |
| ai003 | missing | - | candidate only |
| ai004 | missing | - | candidate only |
| ai005 | missing | - | candidate only |
| ai006 | missing | - | candidate only |
| home (default login) | valid | max | candidate only |

Slots ai003 to ai006 need the one-time login above. One empty login
directory left over from an earlier attempt has no login and is not in any
pool.

## Current limits

- Both Claude workers use the broker: the SDK topic worker and the resident
  console worker (since #1282). The console selects a slot for fresh
  sessions, records a provider rejection with its reset, and, with failover
  on, moves a resumed session whose pinned slot is unavailable. It stops the
  resident console before the copy and restarts it on the new slot with
  `--resume`. Its usage windows come from its status line (see Usage
  observations).
- For consoles on slot directories, a provider rejection in the middle of a
  turn does not move that turn. The
  slot is excluded until its reset, and the next admitted input (or the quota
  continuation) moves the session. A seat-proxied session moves at the
  refused request itself, and before it, at the floor. A console turn settles a mid-turn
  rejection only once the console is idle. Running background agents can keep
  it busy until they end or the turn is interrupted.
- Gateway's `/status` does not show the per-slot report yet. Use the
  `report` command.
- Failover copies local history only. Server-side state tied to the old
  account, such as prompt cache, does not move. The first turn after a move
  can cost more.
