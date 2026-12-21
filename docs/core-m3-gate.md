# Core rewrite M3: adapters in use

Status: **M3 gate green locally on ITACA and in CI at `55ea03dd` (run
48789424122; job `core` green on the first attempt, the old-engine flake in
`semantic_routing_io.py` green on rerun), 2026-12-11; awaiting adversarial
review (§7.11).** Milestone M3 of
[core-spec](core-spec.md) §5 and §2.1. Built on M2 (PR #1533, `feat/m2-core`; round 2 at `df475c7e` merged in). Nothing is wired into production
([ADR 0001](adr/0001-core-beside-the-old-engine.md)); the old engine is
unchanged.

## What M3 adds

| Part | Where | Notes |
|---|---|---|
| Adapter kit (shared) | [`adapters/kit`](../adapters/kit) | Contract loop, two-phase submit, steer echoes, journal and late evidence, MCP controller helper and hook helper over a bridge socket, the stop hook that asks the core before each continuation, the brake ([ADR 0009](adr/0009-production-adapters.md)) |
| Claude adapter, modes `sdk` and `console` | [`adapters/claude-contract`](../adapters/claude-contract) | `sdk`: stream-JSON with control callbacks; `console`: the interactive console in its own tmux server, command hooks, transcript, `external_writer` |
| Codex adapter | [`adapters/codex-contract`](../adapters/codex-contract) | `codex app-server` per session; the core's goal mirrored into the thread's native goal held paused, continuations asked of the core at idle and started by the adapter |
| ACP-family adapter | [`adapters/acp-contract`](../adapters/acp-contract) | Profiles `qwen`, `goose`, `antigravity`, `muse`, `minimax` (MiniMax steers; Muse too since #1631, over `muse serve`). `qwen` and `minimax` were removed later (#1721) |
| Native fixture harnesses | [`tests/native_fixtures`](../tests/native_fixtures) | Fake Claude Code (stream-JSON and console), Codex app-server and ACP agent acting out the suite's `[fixture:...]` directives in each native protocol |
| Routes, R4 runner, M3 journeys, new-engine soak | [`tests/core_routes`](../tests/core_routes) | `routes.py`, `conformance.py`, `journeys.py`, `soak.py` |
| Test entry | [`crates/daimon-test-entry`](../crates/daimon-test-entry) | Adapter per harness with arguments, placeholders, workspaces created, `relocate` and `select_harness` controls, drafts as projections |
| Attention module | [`modules/attention`](../modules/attention) | Heartbeat, alerts, inbox and mailbox returns as module originals; sources, gate, bounded backlog and batches in the conversation's module record (#1823); never queued twice, never piled, a lost outcome kept and raised, never dismissed (J6) |
| Core fixes found by the adapters | [`m3_findings.rs`](../crates/daimon-core/tests/m3_findings.rs) | See below; contract 1.1 |

## The M3 gate (§2.1)

### Conformance suite per adapter and declared profile (A.4, R4)

`python3 -B tests/core_routes/conformance.py target/debug --jobs 1`, final run
(after review round 3; 29 cases):

| Route | Adapter, profile | Passed | Failed | Skipped (capability not declared) |
|---|---|---:|---:|---:|
| `claude-sdk` | claude, `sdk` | 28 | 0 | 1 (`external_writer`) |
| `claude-console` | claude, `console` | 29 | 0 | 54.6 |
| `codex` | codex, `app-server` | 28 | 0 | 1 (`external_writer`) |
| `acp-qwen` | acp, `qwen` | 18 | 0 | 67.1 |
| `acp-goose` | acp, `goose` | 18 | 0 | 63.1 |
| `acp-antigravity` | acp, `antigravity` | 18 | 0 | 53.5 |
| `acp-muse` | acp, `muse` | 18 | 0 | 59.3 |
| `acp-minimax` | acp, `minimax` | 22 | 0 | 58.3 |

After the merge of M2 round 2 the suite has 27 cases (the new one: a worker
serving as another identity leaves originals queued). Codex now declares a
native goal, so the five goal cases run on it too.

The reference adapter passes all 29 cases under its nine profiles.
Two earlier full runs each showed one failure, in `claude-console`
`uncertain_on_missing_outcome`: the console fixture read a pasted line feed
as a carriage return, so its one-time directive fired twice; fixed in the
fixture, then green.

The goal cases (`goal_continues_while_progressing`,
`goal_brakes_on_repetition_and_stays_open`,
`hold_suppresses_continuation`, `stale_or_paused_goal_never_continues`,
`pending_human_original_goes_first`, `goal_pause_correction_restart_sequence`)
pass on both Claude modes and on Codex: the real stop-hook form of J5/J7
(Claude), and the idle point where Codex's held goal runner would continue
(Codex), with the adapter asking the core before every continuation.

### Journeys on the real adapters

`python3 -B tests/core_routes/journeys.py target/debug`: 80 of 80 pass.

| Journey | Routes | What is asserted (engine-neutral) |
|---|---|---|
| J4, consultation both ways | `claude-sdk` ↔ `codex`, `claude-console` ↔ `codex` | one answer at the promised place whose text covers both the consulted side's return and the 60/40 correction; the harness received the correction once and before the return; the correction has its own answer (ADR 0007); no replay exception at all |
| J4, audiences and empty results | `claude-sdk`, `claude-console`, `codex` | a private web original (human 200) and a public Telegram original never share a turn; the private one is answered only to its human, nothing of it reaches Telegram; an empty result delivers nothing (no made-up text) and leaves the original unanswered |
| J5 on Codex | `codex` | the model resumes its native goal behind the adapter's back while the core's goal is paused: the runner's own turn is interrupted at once, the pause holds, no continuation runs |
| J6 | every route | heartbeats settle on schedule; an inbox item offered twice is queued once; an alert whose outcome is lost stays uncertain (never sent again, never dismissed by age: #1823 design §9.1), and heartbeats go on |
| J8 | every route (relocate, then a harness change to Codex, or to Claude from Codex) | the conversation keeps its relocated workspace, the new native session works there and receives the continuity seed |
| J9 | every route | a turn completes while the identity host is silent; a refused binding stops new work |
| J10 | every route | the harness receives the standing identity (system-prompt rank for Claude and Codex, first prompt for ACP); the core records the attestation |
| J11 | every route | a Telegram and a web original in one conversation are each answered on their own surface and place |
| J12 | every route | quota refused before work: retained, the human told, same harness and session, served after; quota after work: reconciliation, never re-entered |
| J13 | every route | a burst of originals: every reply visible while drafts and reactions use the projection share |
| J14 | every route | an outcome that never comes: uncertain, other topics keep being served, resolved and served |
| J15 | every route | a helper the harness launches with a stripped environment reaches its service with the placeholder from `open` |

J5, J7 and J16 run against every adapter as suite cases (above) and,
unchanged, through the reference adapter (`tests/core_journeys`, all pass).
**J6 runs against the new core** through the attention module
(`modules/attention`): seven cases through the reference
(`tests/core_journeys/j06_attention.py`: heartbeat on schedule and never
piled; alert, inbox and mailbox settled once with duplicates not queued; a
human original first; a return in flight across a restart, not replayed;
`retained_unsent` then settled, never relabeled (F10); a lost return
kept uncertain, never resent nor dismissed by age, while heartbeats go on
(#1823); a stop holds heartbeats without piling
them while other conversations go on (F1)), and one case per production
route (above). The M4 branch routes the old engine's heartbeat and alert
producers; on the new engine they call `daimon_attention::offer`. Since
#1823 P2 the heartbeat is a schedule source of the module's shared driver
(`daimon_attention::driver::run`): its batches are originals of the module
`attention`, one pending per conversation, kept in the conversation's
module record. A batch that was interrupted, or whose outcome is uncertain,
is kept unreconciled with its membership and never offered again on that
inference; each step commits only against the snapshot its poll began
under; every key carries the record's sequence number; and each source's
state, the backlog and the batch text stay within their bounds (review of
#1855). Since r3 the record is measured as stored, with a reserve that
keeps every settlement committable; evidence is in the content store
before the original naming it exists; the assembled prompt is measured;
a malformed collection member never clears an incident; and an operator
re-offer offers the members whole or is refused.

### Parity soak on each route (new engine) against the old engine's baseline

Both measured on ITACA (16 CPUs), the same day, with `--interval 20`
(human-paced) for 15 minutes of steady traffic, **under the same delivery
regime**: Telegram writes (replies and drafts) paced at 1 s per chat, four
routes per chat, as the old engine does in a private chat.

- Old engine: `scripts/parity_soak.py target/release/telecodex --hours 0.25`
  (binary sha256 `5b383fe2…`; load average 1.7-2.9). 917 s, 172 originals,
  every invariant 0. Its per-route figures are committed as
  [`tests/core_routes/old-engine-baseline-itaca-20261211.json`](../tests/core_routes/old-engine-baseline-itaca-20261211.json),
  which the new soak reads.
- New engine (review round 6, `853b67aa`): `tests/core_routes/soak.py
  target/debug --minutes 15` (load average 1.7-2.3). 377 originals over
  eight routes, 44 warm samples per route, every invariant 0 (steady and with
  faults), all eight faults contained with their specific evidence, each
  fault's topic served again, exit 0.

The soak is now a gate, not a measurement: it exits non-zero when a route has
fewer warm first-text samples than required (10; 2 in a smoke), when a
route's warm p95 exceeds the old engine's baseline + 250 ms (ACP routes the
old engine did not run use `acp-qwen`'s) for first text, admission or the
complete reply (since the cross-check of 2026-12-13: the baseline JSON keeps
the old engine's gateway warm p95 of admission and of the complete reply,
from its soak on ITACA the same day), when a requested fault applies to a
selected route but is not observed, or when a fault's precondition (the turn
started, the turn showed text) never held. Faults are assigned to any
selected route that can carry them (`acp_reconnect` to an ACP route, the rest
to any) and the report keeps `fault_routes` and `faults_not_applicable`.
The test entry writes to each chat under the old engine's limit, one reply
or draft per pacing interval (`telegram_pacing_ms` 1000 unless set; 0, no
per-chat pacing, only when set explicitly; `--burst 1`, the default); `--burst 2` (a
draft never takes a final reply's write) is a separate trial of that policy.
The report's `per_chat_limit` counts writes to one chat closer together than
the pacing, with the fake Bot API as referee.
`acp_reconnect` is real: the ACP agent process is killed mid-turn (the
connection drops); the original goes uncertain, is resolved by the human,
never replayed, and the adapter starts a new agent on the same session, which
serves the topic again.

Added first-text p95, warm (ms):

| Route | Old engine (baseline) | Gate: baseline + 250 | New engine |
|---|---:|---:|---:|
| `acp-antigravity` | — (acp-qwen used) | 267.9 | 53.3 |
| `acp-goose` | — (acp-qwen used) | 267.9 | 50.6 |
| `acp-minimax` | — (acp-qwen used) | 267.9 | 61 |
| `acp-muse` | — (acp-qwen used) | 267.9 | 63.2 |
| `acp-qwen` | 17.9 | 267.9 | 51.1 |
| `claude-console` | 1.0 | 251.0 | 58.1 |
| `claude-sdk` | 620.4 | 870.4 | 66.5 |
| `codex` | 11.3 | 261.3 | 68 |

Caveats: the new engine runs as a debug build, the old as release; the new
soak takes the direct native baseline as zero (conservative). Fixtures
timestamp their first text themselves (a draft for Claude SDK and Codex, the
console's first transcript entry, the ACP agent's first chunk).

### Live checks against the real harnesses on ITACA

Through the test entry and the new core, isolated state, nothing wired:

| Harness | Version | Result |
|---|---|---|
| Claude Code, `sdk` (model haiku) | 2.1.332 | a turn answered; a steer during a tool call incorporated (`steer`/`incorporated`, the answer covers it); with a goal set, the Stop hook asked the core three times, three continuations ran, and the adapter's brake completed the goal (round 2; that brake was wrong and is replaced, see review round 3: it now records a brake and keeps the goal, checked by the suite on both Claude modes and Codex) |
| Claude Code, `console` (model haiku, tmux) | 2.1.332-2.1.345 | the same three checks pass after three fixes found live: start-up confirmations (folder trust, bypass mode) are accepted unattended; the answer is taken from the Stop hook's `last_assistant_message` when the transcript lags; a thinking-only entry no longer ends a turn |
| Codex app-server | 0.167.0 | a turn answered; a steer incorporated; with a goal set, the core's goal was mirrored natively as `paused`, the adapter asked the core at each idle, three continuations ran (all five native turns started by the adapter, none by Codex's runner), and the brake cleared the goal natively too (round 2; now replaced by the recorded brake, see review round 3) |
| Antigravity `agy acp` | 1.5.25 | opened, probed, a turn answered |
| MiniMax Code `mcode acp` | 0.8.0 | opened, probed; the provider refused the prompt ("insufficient balance (1008)"), reported as `refused_before_work` (quota) |
| Qwen Code (the production runtime `qwen-native-0.28.7`, model `qwen4-max`, the production profile's token-plan key read from its file with `--env-file`, a scratch HOME) | 0.28.7 | opened, probed; the provider refused the prompt: `403 Access to model denied. Please make sure you are eligible for using the model.` The same refusal came with the default configuration, so it is the account's model access, not the adapter. Reported as `refused_before_work` (unavailable) after a fix: it was uncertain, because Qwen sends empty message chunks before failing |
| Muse `muse acp` | 1.4.28 | opened, probed, a turn answered |
| Goose `goose-acp` (the qualified 1.60.2 build kept on ITACA, no install needed; provider `claude-code`, model haiku) | 1.60.2 | opened, probed, a turn answered |

### Sizes (A.5, informative)

`scripts/size_budget.py`:

| Part | Lines | Budget |
|---|---:|---:|
| Core | 4,935 | 10,000 |
| Adapter: reference | 1,109 | 1,500 |
| Adapter kit (shared) | 1,845 | 2,000 (raised, see below) |
| Adapter: claude (two modes) | 957 | 1,500 |
| Adapter: codex | 510 | 1,500 |
| Adapter: acp family (five agents) | 401 | 1,500 |
| Production adapters together (kit included) | 3,713 | 4,500 |
| Module: attention | 141 | 3,000 |

**Budget change for the kit (1,500 to 2,000), with a ceiling for the set.**
A.5 budgets each adapter at about 1,500 lines. The kit is the part of the
three production adapters that would otherwise be written three times (the
contract loop, two-phase submit, steering, the journal and late evidence,
the stop hook and brake, the bridge, the MCP and hook helpers); §7.2 forbids
that duplication. Trimming it below 1,500 would move code back into the
adapters, not remove it. So the kit gets its own line of 2,000, and the kit
with the three adapters gets a ceiling of 4,500 (three adapters' budgets);
they are at 3,592. Against today: Claude 16,500, Codex 9,600, ACP 4,400,
Muse 1,300 and Antigravity 600, about 32,400 lines.

## Core and contract changes found by the adapters

Each has a regression test in `crates/daimon-core/tests/m3_findings.rs` that
fails without the fix:

1. **F14**: a consultation that returned before the turn that opened it
   ended let that turn's text ("consulting...") answer the human original, and
   the return answered it again. The original now waits while its
   consultation's return is unanswered.
2. **F14/J16** (superseded): M3 first held a correction that arrived while
   the consulting turn ran until the return. M2 round 2 decided the other
   way ([ADR 0007](adr/0007-only-the-consulted-obligation-waits.md): only the
   consulted obligation waits), so that change was dropped in the merge of
   `feat/m2-core` at `df475c7e`; the suite's M2 consultation case passes
   on every route.
3. **F8**: `relocate_failed` for an older relocation cancelled a newer one.
   Contract 1.1 adds the refused `workspace` (optional, compatible); the core
   ignores a failure that does not name the pending relocation.
4. **F11 / J2 `expired_permits`**: a refused identity binding fenced the
   sessions for good; a renewed binding now lifts the fence and the kept
   originals are served.

The conformance suite changed in two places, both recorded in R4: it takes
adapter arguments and runs in real workspace directories, and its quota case
accepts a refusal the harness proves before any work after the prompt was
written (the core records that attempt as declined) beside the reference's
refusal at prepare.

## Review round 3 (SabioAstra, M3 r1), point by point

1. **The brake completed a goal that could still be progressing.** Fixed.
   The kit (and the reference adapter) no longer emit `GoalClear`. The brake
   stops asking to continue a goal *revision* when two continuations in a row
   give the same answer, or after 50 continuations of one revision, and sends
   the new contract event `continuation_braked {goal_revision, reason}`
   (contract 1.2). The core records `Goal.braked {revision, reason, at}`,
   keeps the goal's status, tells the conversation's home, and refuses any
   further continuation of that revision (`ContinuationRefusal::Braked`); a
   new revision continues again. `Complete` comes only from an explicit
   decision (the session's `goal_clear`, or the human). Suite cases on
   Claude SDK, Claude console and Codex (and the reference):
   `goal_continues_while_progressing` (five distinct continuations, then the
   session completes the goal; never braked) and
   `goal_brakes_on_repetition_and_stays_open` (two equal answers: braked on
   the current revision, goal still active, no further continuation).
   *Since #1741 the adapters have no brake and the event is gone: the core
   pauses the goal after five continuations with no tool run.*
2. **Recovery could credit the wrong message.** Fixed. Backends return the
   native history as positions (Claude: transcript line; Codex: user item
   index from `thread/read`; ACP: replayed user message index) and the
   position at which each attempt was sent (its anchor, kept in the journal).
   A steer is credited only by an exact (normalized) match at or after its
   anchor, and each native entry credits at most one attempt; otherwise the
   attempt stays uncertain. New suite case
   `lost_steer_ack_identical_text_needs_its_own_evidence` (two identical
   steers, native evidence of one: one incorporated, one uncertain).
   *Since #1721 nothing is credited from the native history: see ADR 0009,
   point 1.*
3. **Audiences and empty results.** Fixed. Contract 1.2 adds the capability
   `part_audiences`; production adapters do not declare it (their harnesses
   carry no audience marks), so the core never puts originals of different
   audiences in one turn and never offers a steer of another audience to a
   running turn. An empty result gives zero parts (no `(no text)`); the
   obligation stays open (`unanswered`). Core test
   `j4_audiences_kept_apart_without_part_audiences`; journeys on
   `claude-sdk`, `claude-console` and `codex` observe what each
   destination received.
4. **Exclusivity and persistence.** Fixed. `open` takes the session lock
   before it replaces the bridge socket and fails the open if the lock fails;
   journal writes return errors: a failure before `prepared` refuses the turn
   before work, a failure before submit ends it refused before work without
   sending, a failure on a steer declines it. `tests/core_routes/kit_checks.py`
   (in CI): K1 a second worker waits while the owner's console hooks still
   reach the owner, and opens after it leaves; K2 a read-only state directory
   refuses the turn and the harness never sees the prompt.
5. **The soak did not enforce its threshold.** Fixed; see the soak section:
   missing samples, p95 over baseline + 250, a fault not observed, or a
   precondition that never held fail the run; `acp_reconnect` kills the ACP
   agent; faults go to any capable selected route and the report keeps the
   route-fault relation; both engines measured under 1 s per chat pacing.

Improvements:

- **J4 cross.** The promised answer is now asserted to contain both the
  consulted side's return and "60/40", and the harness is checked to have
  received the correction before the return. `replay_allowed` is gone from
  J4 cross: no original in it may be replayed.
- **Scope per route.** J6 is M4's attention; on the new engine it runs
  through `modules/attention` (M3 only proves the route). Codex: since round
  2 the adapter gates Codex's native goal runner under the core (continuation
  at idle, decided by the core; turns nobody asked for are interrupted), so
  goal-dependent Codex conversations need not stay on the old engine for that
  reason. Live status recorded above: Goose (qualified 1.60.2 build) and Muse
  answered real turns; Qwen is refused by the provider (403, model access);
  MiniMax refused for balance. The documented kit overrun is accepted by the
  reviewer.

## Review round 4 (SabioAstra, M3 r2), point by point

Branch merged with `feat/m2-core` at `2a0ecaba` first.

1. **A continuation could mix audiences.** Fixed by the merged M2 rule: a
   turn's audience is fixed when it is created; a turn with no originals yet
   (a continuation) has the audience everyone, so only originals for
   everyone are steered into it, before or after any acknowledgement. Core
   test `continuation_audience_fixed_before_first_ack`: a private and a
   public original arrive while a continuation runs, before any
   acknowledgement; only the public one is offered, the continuation never
   covers the private one (so no draft of it is projected there), and each
   destination receives only its own answer.
2. **A continuation could reach the model without its journal entry.**
   Fixed: the kit writes the continuation turn first; if that fails it
   releases the hook without a prompt, drops the provisional turn and reports
   `refused_before_work`. `kit_checks.py` K2 (continuation): the state
   directory turns read-only between the continuation request and the grant;
   the outcome is a refusal and Codex never receives the continuation.
3. **Recovery could still credit an older duplicate.** Fixed: an unknown
   native position is explicit (`anchor: Option`), never zero: Claude's
   unreadable transcript and Codex's failed `thread/read` give none, and an
   attempt without a position is never credited. A steer is credited only
   when the matching entries after its anchor cover every attempt that could
   claim them (identical attempts sent later or with an unknown position, and
   earlier identical ones, confirmed or not, with no entry before the
   anchor). Ambiguity stays unconfirmed, for reconciliation. Tests in
   `adapters/kit/tests/credit.rs` (unknown position with an older duplicate;
   two identical attempts and one entry; a confirmed identical attempt keeps
   its entry; two attempts with two entries; its own entry after an older
   duplicate) and the Claude transcript test.
4. **Codex could report a pause it never confirmed.** Fixed: Codex goal
   changes are sent with their answer awaited; until Codex confirms, the kit
   sends no `goal_synced` and asks no continuation; a refusal is retried,
   and Codex's runner going active or starting a turn on its own makes the
   state unconfirmed again. `kit_checks.py` K3 (fixture fault file
   `goal-fault.json`): with the answer delayed 2.5 s, a turn ending meanwhile
   asks nothing and no `goal_synced` appears until Codex answers; refused
   once, the revision is synced only after the retry.
5. **The soak's 8/8 did not prove the eight faults.** Fixed: each fault is
   contained only with its own evidence: `worker_crash` and `lost_outcome`
   uncertain before the human resolved them, then resolved, exposed exactly
   once; `acp_reconnect` agent killed mid-turn, uncertain or settled, exposed
   once, a new agent serves; `telegram_restart`, `gateway_restart` and
   `deploy_rollback` restarted (or deployed and rolled back) mid-turn,
   settled, exposed once; `quota_refusal` the human told, then settled;
   `expired_permits` no work while refused, served only after renewal. The
   judge now waits for `resolved` too (the affected originals were reported
   with a null outcome before). Negative control
   (`soak.py --negative-control`, in CI): every fault disarmed; it passes only
   when the evaluator reports none of them contained (all eight reported
   with the missing evidence). 15-minute run on `ae43a46a` (this round's code;
   the only later code change is formatting of one test): 377 originals,
   every invariant 0, all eight faults contained with their evidence, warm
   added first-text p95 53.5-74.5 ms (44 warm samples per route),
   every route within baseline + 250 ms, exit 0. A first run on `c4e3b8fd`
   failed (exit 1) on `acp_reconnect` and `lost_outcome`: their evidence was
   complete, but the judge looked for the uncertain notice before the paced
   Telegram writer had published it; the judge now waits up to 10 s for it.

## Review round 5 (SabioAstra, M3 r3), point by point

Closed by the reviewer from round 4: continuation audience, continuation
journal write, latency measurement.

1. **A Codex answer could confirm the wrong goal revision.** Fixed: a Codex
   goal change keeps its thread and core revision until answered; only the
   answer to the latest revision asked counts, and the kit ignores an answer
   for another revision. `kit_checks.py` K3 now also overlaps revisions:
   C is answered late (1.5 s) while D, asked just after, is refused once and
   its retry answered at about 3.7 s. Until D's own retry is confirmed there
   is no `goal_synced` and no continuation request. With the previous kit and
   adapter the same check fails (`goal_synced` for D on C's answer).
2. **Recovery could credit the second of two identical attempts with the
   first one's evidence.** Fixed: an earlier identical attempt is accounted
   for only by an entry after its own anchor and before the later attempt's
   (each entry serving one attempt, oldest first). Kit tests: the reviewer's
   case (sent at 2 and 3, old entry at 1, one entry at 4) leaves both
   unconfirmed; an earlier attempt with its own entry leaves the later one
   its entry.
3. **The quota evaluator accepted another original's notice.** Fixed: quota
   is contained only with a quota refusal (before work) in a turn of the
   affected original's own attempts, a notice whose `x_covers` names that
   original, and settlement. `tests/core_routes/soak_evaluator_test.py` (in
   CI) checks the evaluator offline, with a foreign notice, a missing refusal
   and another refusal reason as negative controls.
4. **The candidate carried M2's host before the Stop fix.** Fixed: merged
   `feat/m2-core` at `d7bda921` and then master `34472456` (M2's squash,
   whose tree is identical to `d7bda921`); `crates/daimon-core/src/host.rs`
   equals approved M2. The `host_end` regressions (3) and every M3 test pass
   on the merged commit; the 15-minute soak above ran on it.

## Review round 6 (SabioAstra, M3 r4), point by point

1. **A late write could restore an older goal after the newer one was
   confirmed.** Fixed: Codex goal writes go one at a time per thread. While
   one awaits its answer, the latest wanted state waits and is written after
   it, and only its own answer confirms it. `kit_checks.py` K3 adds the
   reversed completion order: E is answered late, and F is asked after it
   (Codex would answer F at once). F is synced only after its own write, and
   once both are done Codex's own goal reads F. The previous adapter fails
   this check (F synced before E's write ended).
2. **A partial match could account for an earlier steer.** Fixed: an
   earlier identical steer is accounted for only by an entry with exactly its
   normalized text. Kit test with the reviewer's case ("seguí esperando" at
   2, one "seguí" at 4, sends at 2 and 3): neither attempt is credited.
   Eight kit tests in all.

## Gaps and limits

- Audience-limited parts (`private=HUMAN`) are produced only by the
  reference; real harnesses have no audience marker.
- The console route needs tmux; the fixture console is a raw-terminal
  program, not Claude Code's TUI. The live console checks above are the
  evidence for the real TUI.
- Qwen's real prompt is refused by the provider for this account's model
  access (403), with the production profile; a Qwen turn needs that access.
- Goose was checked with the qualified build in /srv, not a release on PATH;
  ITACA's configured Goose slot is the deploy canary.
- Accepting the console's folder-trust dialog trusts the enclosing
  repository, as the dialog says (on ITACA, `/tmp` is a repository).
- Adversarial review (§7.11) of the kit, the adapters, the attention module
  and the core fixes.
