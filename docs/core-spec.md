# Daimon fleet rewrite, starting with the Gateway core: a plan built on continuity

Status: **plan; isolated work may start.** Documentation only. Revised
2026-12-10 with that day's failure classes (A.2.1) and a concrete parity gate
per step (§2.1). Revised 2026-12-11 with the adversarial review of the merged
plan (review log, §10). M0, M1 and an isolated M2 prototype may start now;
each start condition (§0) blocks only the operation it protects.

## 0. Start condition

Each condition blocks only the operation it protects, checked and recorded by
the maintainers. Work that touches no live conversation needs none of them:
M0 (read-only inventory and baseline), M1 (export and verify from snapshots)
and M2 (core, reference adapter and test entry, never wired into production)
may proceed now, as the paired human's current request allows. The
conversations served today stay on the current engine meanwhile.

| Condition | Blocks |
|---|---|
| Every item of the 2026-12-08 agreements ledger is done and verified live | Moving any real conversation (M4 flip on a real conversation, M5) |
| A body runs on the shared Claude pool and its daimons answer normally | Moving that body's conversations; a fault on another body stops only that body's moves |
| The alert-attention habit is live: incidents are picked up and resolved or repaired, and resolved alerts leave the human's view | M5 batches (the seven-day watch depends on it) |
| No open P0 incident | Any M4/M5 step on the conversations or body the incident touches |

The criterion for every step is one thing:

> **Nothing breaks the continuity of the daimons and of their work.**
> Mechanisms are what is being evaluated. None of them is protected by
> existing.

The plan was rebuilt on this criterion by the designated reviewer and adopted
here. Facts about today's code are measured at DaimonApp `origin/master`
`cbf58164` (2026-12-08) and summarized in the appendix. Everything about
*usage* is measured in M0; until then it is inference and is marked so.

## 1. The continuity contract

This is the whole list of what must survive every step. A step that breaks any
item is not merged; a step that keeps all of them may delete anything else.

| # | What survives | Concretely |
|---|---|---|
| C1 | **Each daimon stays itself** | Identity, keys, signed bindings, Tribe membership, standing identity per body, its memory (DMK) untouched |
| C2 | **Each conversation stays the same place** | Same id from the human's side (Telegram topic, web, Matrix), its full history readable, its workspace, its paired human, its checkpoint |
| C3 | **The native thread of thought continues** | The current native session resumes; when it cannot (harness change, incompatible store), the new session starts from a continuity seed and the old one is archived read-only, never deleted. An archived session never resumes by itself: only an explicit `bind` of the operator, with no turn in flight and no goal set, brings it back |
| C4 | **No human word is lost silently or answered twice** | Every received original keeps its receipts; an `uncertain` one is told to the human, never replayed automatically, and holds nothing back: nobody has to settle it |
| C5 | **Work in flight is carried, not dropped** | At cutover a conversation is at rest, or its running turn finishes first; queued and retained originals move with it; goals keep objective, status and authorship |
| C6 | **Beings can still reach each other** | Who can address whom (Tribe, mailbox, A2A, session requests) is the same set, or wider only by an explicit human decision |
| C7 | **What was published stays reachable** | Home artifacts, publications and their links keep resolving |
| C8 | **The human keeps the brake** | At every moment the paired human can stop a conversation's work, or everything on a host for a time, and see that it stopped |

**Functions already decided that must keep working now and survive the rewrite.**
Each is a function, not a mechanism: the current choice is named, and any part
may be replaced, or a better alternative adopted, when it serves the function
better, recorded as an ADR (§7).

| # | Function that survives | Current choice | Source |
|---|---|---|---|
| C9 | **One publication, every surface**: what a daimon publishes appears in its home and its shared places under one permission check | Daimon Home on the web and the Holodeck house, rendering the same surface | Refactor roadmap of 2026-11-29, "Done when" 1 and 5 (private operations record); [project contract](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/project-contract.md) |
| C10 | **Organizing principle, not a fixed stack**: every action is available as a CLI command and as an MCP tool with typed results (but ordering and ending the pause of everything, which only the person does: C8 goes first); beings and conversations coordinate agent to agent; one UI description layer is shared by homes, Holodeck and apps | Rust core, A2A, A2UI | Default app stack, 2026-11-29; architecture review of 2026-12-06 (private operations record) |
| C11 | **Work keeps its order**: continuing work is versioned, its issues and state live with the project and stay recoverable without a forge, and each conversation knows which project and revision it is working on | Git repositories, the project's distributed work record | [Project contract](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/project-contract.md); [work standard](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/work-standard.md) clauses 2-4 |
| C12 | **Each conversation has its own place to work**, never shared with another and kept across a harness change | One permanent workspace folder per topic with its own checkout | [Work standard](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/work-standard.md) clauses 1-2 |

Everything not in these tables is a mechanism: owner-socket commands, client API
shapes, projected text formats, Telegram command names, heartbeat batching,
provider fallback, the global admission epoch of the old Stop, static lists, per-harness entry paths, observer
cards, workflows. A mechanism stays only if it earns its place (§3).

## 2. How continuity is checked

Efficiency is reverence: the gates are the minimum that protects C1-C12, and a
check that protects no contract point is dropped.

1. **Export and verify, once per move.** `gateway continuity export` writes a
   conversation's C1-C12 state as one self-checking bundle (history with
   digest, originals with receipts and attachments, voice captures with their
   attributed transcripts, goals with pause and accounting, pending
   consultations, native session refs, surface addresses, reachability,
   published links, project, revision, checkpoint and workspace), read from a
   snapshot without writing.
   `gateway continuity verify` checks the bundle against the new engine after
   the move: nothing lost or duplicated, the session resumed (or seeded with a
   recorded reason), addresses and links resolving. The same bundle is the
   rollback: re-import into the other engine, with anything accepted after the
   flip. Old tables are not dual-written.
2. **One live exchange.** The human writes, the daimon answers in the same
   thread remembering the previous turns, and the human can stop it and see it
   stop (C8). This is the gate that matters.

**Proportionality** applies only to rebuildable caches and projections (status
cards, search indexes, rendered views): if one is lost and rebuilding it is
costly, it is not rebuilt, and one line in the move record names it. A loss of
anything the contract C1-C12 names (an original, an attachment, a goal, a
pending consultation, a checkpoint, a workspace) stops the move of **that**
conversation until it is recovered; other conversations go on.

**Verification is not self-referential.** An exporter and a verifier written
together can omit the same thing and agree. M1 therefore also restores each
fixture bundle into an isolated, empty store and compares it with an
**expected result built from the test's originals**, not from the exporter's
output: a voice clip and its attributed transcript, a recoverable attachment
(opened after restore), a paused goal with its spend, a pending consultation,
and the conversation's project, revision, checkpoint and workspace (the
checkpoint is recovered after restore). These fit the existing fixtures.

The adapter conformance suite (A.4) and the size budgets (A.5) are acceptance
for the new code itself.

### 2.1 Parity journeys: what gates each step

Export, verify and the live exchange prove that one conversation moved. They do
not prove that the new code handles faults and edge cases as well as the old
code did. Each milestone is therefore also gated by **parity journeys**:
automated journeys that already run in CI today, with no model, synthetic
data and isolated state (fake Bot API, fake web client, fake Matrix host,
fixture workers and a fake Codex app-server). Parity means the same *outcomes*
for the human and the daimon. It never means the same mechanisms, tables or
text formats.

**Parity rule.**

1. **Baseline (M0).** Every journey runs against the old engine at one
   recorded commit. Each one is recorded as *passes* or as a *known failure*
   with its class (A.2, A.2.1, A.2.2).
2. **No regression.** The new engine must give the same baseline result for
   every journey that passes on the old engine, and must pass every known
   failure whose class it claims to remove. A known failure of the old engine
   is a test to turn green, never an obstacle to writing the replacement.
3. **Outcomes, not mechanisms.** Many journeys today read the old store or an
   owner-socket reply shape. In M1, each journey is rewritten to assert the
   same outcome through an engine-neutral observation surface: the fake
   surfaces (what the human saw), the fixture workers' native records (what the
   harness received) and the continuity bundle (§2). If a journey cannot be
   rewritten that way, it protects a mechanism, not continuity. It is dropped
   with one line in the move record. This rewrite is the same work as
   export and verify (the journeys read the bundle), so it is not a second
   framework. It is done in two passes: in M1 for the journeys that protect C4
   and C8 (J1, J2, J3, J4, J7), and for each other journey before the first
   gate that runs it against the new engine (M2 or M4).
4. **Dropped mechanisms.** A journey that exists only for a mechanism with a
   *drop* verdict (§3) is deleted together with that mechanism, citing its M0
   row.
5. **Every class has a journey that exercises it.** Each failure class in A.2,
   A.2.1 and A.2.2 is named by at least one journey below and has one core-level
   regression test from M2 on (§7.5). Most fixes of 2026-12-10 were proven by
   unit tests on old store functions, which cannot run against the new
   engine. So where a named journey does not yet reproduce its class, M1 adds
   the case: J8 migrates the workspace of a Claude-served general
   conversation (F9); J6 settles a heartbeat return `retained_unsent`, then
   lets a generic settlement and an owner resume run (F10); J9 stalls the
   Matrix host's body-status call during turn starts (F11); J4 sends a late
   packet of web-only originals (F14(b)). A journey that passes at baseline
   without exercising its class proves nothing about it.
6. **Unconditional.** The gate runs every journey on every pull request to
   the core, an adapter or a module, not only when CI's path filter selects
   its job: once, when the pull request is ready for review. A draft has not
   passed the gate, and cannot merge.

| Id | Journey | Protects | Classes | Implemented today by (all in CI) |
|---|---|---|---|---|
| J1 | Every original is kept and answered once, and its complete reply becomes visible; the native result and the delivery of each part to each destination are observed separately, and a lost acknowledgement of the last published part leaves that delivery uncertain, not the turn (M1 adds the case, with a restart) | C4 | — | `scripts/parity_soak.py --smoke --strict` invariants (`lost_original`, `unsafe_replay`, `partial_marked_complete`, `no_visible_status_or_reply`, `reply_without_native_terminal`); `tests/ingress_io.py`, `tests/original_delivery_io.py`, `tests/late_originals_io.py` |
| J2 | Under each fault, J1 holds and the topic serves again by itself, also after its worker is killed in a tool or while it thinks | C4, C5 | F1 | Parity soak faults `worker_crash`, `gateway_restart`, `telegram_restart`, `acp_reconnect`, `quota_refusal`, `expired_permits`, `deploy_rollback` |
| J3 | A human message sent during a running turn reaches that turn, whatever its kind (text, reply quoting the turn, voice transcript, file); a steer whose acknowledgement is lost is neither duplicated nor dropped after a restart (M1 adds the case) | C4 | F5, F13 | `tests/media_steer_io.py`, `tests/conversation_live_response_http_io.py`, `tests/ingress_io.py` |
| J4 | An answer reaches the original it was promised to, on that original's surface, after a handoff, a continuation, a consultation or a late packet; one owner answers it exactly once; a result covering originals with different audiences shows each audience only its authorized part; an arbiter stays limited to one answer. Run Claude → Codex and Codex → Claude, including a return after the initial turn closed (M1 adds the cases; M3 runs them on the real adapters) | C2, C4 | F14 | `tests/session_requests_io.py`, `tests/routed_native_returns_io.py`, `tests/workflow_native_returns_io.py`, `tests/handoff_direct_work_io.py`, `tests/late_originals_io.py` |
| J5 | Goals keep their objective, status and authorship, and the session controls its goal inside and outside a turn; with J7, one sequence: hook ready to continue, a human correction arrives, the human pauses, a stale continuation arrives late, Gateway restarts. Outcome: the pause holds, zero later continuations, one answer to the correction (M1 adds the sequence) | C5, C8 | F6 | `tests/goal_controls_io.py`, `goal_activation_io.py`, `goal_delegation_io.py`, `goal_recovery_io.py`, `goal_inspection_io.py`, `goal_objective_repair_io.py`, `warm_controller_io.py` |
| J6 | Attention returns (heartbeat, alerts, inbox, mailbox) are offered, settled and never left stuck | C4 | F1, F2, F10 | `tests/heartbeat_io.py` (plain, `--inbox`, `--mailbox`, `--terminal-recovery`), `tests/heartbeat_review_io.py` |
| J7 | The human stops one conversation and sees it stop, and the others go on; a pause survives restart and lease expiry; on an adapter without native interrupt, the turn is still stopped | C8 | F4 | `tests/stopping_io.py` |
| J8 | The workspace stays the conversation's own through relocation and a harness change | C3, C12 | F8, F9 | `tests/workspace_settle_io.py`, `tests/session_workspace_http_io.py`, `tests/topic_projection_io.py --migration`, `tests/topic_harness_migration_io.py` |
| J9 | Beings reach each other, and a slow or silent Matrix host does not stop a turn; local dialogue continues while a delivery that needs current membership waits for it (a member removed during the disconnection is not delivered to); a previous writer that reappears after a move does not take the conversation back | C6 | F7, F11 | `tests/matrix_conversation_http_io.py` (plain and `--funded`), `tests/matrix_publication_http_io.py`, `tests/foreground_signed_io.py`, `tests/tribu_io.py` |
| J10 | Each daimon stays itself in every body and harness | C1 | — | `tests/standing_identity_parity_io.py`, `tests/standing_identity_render_io.py`, `scripts/harness_identity_appendix.py static` |
| J11 | The same conversation and history appear on every surface and client, and published artifacts resolve | C2, C7 | — | `tests/conversation_http_io.py`, `tests/gateway_client_conformance_io.py --holodeck`, `tests/topic_projection_io.py`, `tests/artifacts_io.py`, `tests/artifact_return_io.py`, `tests/artifact_projection_io.py` |
| J12 | A quota limit refuses before work and never changes provider; quota exhausted after the original was accepted or a tool ran keeps account, session, effects and observed spend, the attempt goes to reconciliation, and the same original never re-enters as a first attempt (M1 adds the variant) | C3, C4 | F3 | `tests/provider_quota_io.py`; parity soak `quota_refusal` |
| J13 | Human replies keep priority over projections on a shared surface budget | C4, C8 | F15 | `tests/activity_io.py` (bot-wide cooldown, bounded automatic share, idle-card coalescing) |
| J14 | A record that never settles does not exhaust a shared budget | C4 | F12 | `tests/interaction_asr.py` |
| J15 | An adapter reaches its own services from what the contract gives it, also after a harness upgrade | C3 | F16 | Today, for Claude only: `adapters/claude/human-waiting-test.py`, `adapters/claude/seat-proxy-test.py`. From M2, the conformance case of A.4 (a fixture harness that strips the environment of the processes it launches), run for every adapter |
| J16 | **First delivery.** A test conversation enters through DaimonApp with Telegram disabled, consults an arbiter, receives a human correction while waiting, and delivers one complete answer at the promised place; repeated with a lost acknowledgement, and (from M4) with an engine flip at that instant | C2, C4, C8 | F13, F14 | New in M2 through the test entry |
| J17 | **Every long-running process has an owner and an expiry; none survives without renewal.** A fixture harness starts a detached child that outlives its turn; the adapter's `close` (and a session whose lease is not renewed) leaves no process behind, and restarting the core's own service stops nothing a live session still owns | C3, C5 | F17 | Today, host level only: `skills/computer-health/scripts/process-gc/test_process_gc.py` (Skills repository) for the reaper's grace period, receipts and kill switch. From M3, the conformance case of A.4 for every adapter |

**Gate per step.** A step is not merged, and a milestone does not exit, until
its gate is green. Gates run in CI on the built executable, as the journeys do
today, except the per-conversation gates of M5, which are recorded runs.
Until M4, the journeys reach the new core through a **test entry**: an
isolated test executable that connects the same fake surfaces (Bot API, web
client, Matrix host) to the new core. It is part of M2's work and is never
wired into production.

| Step | Gate |
|---|---|
| **M0** | Baseline: J1-J15 run against the old engine at the M0 commit, and the result of each is recorded (*passes* or *known failure, class*). This is the parity reference, so nothing can fail here. Recorded in [core-m0-inventory.md §4](core-m0-inventory.md#4-parity-baseline-j1-j15): at `eba543c6` all fifteen pass. Several class cases of rule 5 are not exercised yet. |
| **M1** | J1-J4 and J7 are ported to engine-neutral assertions (rule 3) with the class cases of rule 5 and the review cases (J1 lost part acknowledgement, J3 lost steer acknowledgement, J4 consultation in both directions, J5/J7 combined sequence, J12 quota after acceptance), and every journey gives the same result on the old engine as at the M0 baseline (passes, or known failure of its class). At the end of every journey run, `gateway continuity export` of its state verifies clean against the same engine (a round trip), and an isolated restore matches the expected result built from the test's originals (§2). The journeys' stores become the first export/verify fixtures. |
| **M2** | The conformance suite (A.4) passes on the reference adapter under every profile. The core property tests pass. One core-level regression exists per class F1-F16. J1, J2 (`worker_crash`, `gateway_restart`, `quota_refusal` and a new soak fault, `lost_outcome`, added in M2), J3, J4, J5, J7 and J16 pass against the new core through the test entry with the fixture backend. |
| **M3** | Per adapter: the suite passes for its declared profile, and J10 and J15 pass for it; J4's consultation case passes Claude → Codex and Codex → Claude on the real adapters (this also proves the Claude integrator's parity on real work). The parity soak passes on the new engine with that adapter's route (`claude-sdk`, `claude-console`, `acp-qwen`, `codex`, Goose canary): zero invariant violations, every fault held, and added first-text p95 no higher than the old engine's baseline plus the soak's 250 ms budget. |
| **M4** | Every journey that depends on the engine (all except J10's static check and J15) runs twice on the same build: once with the engine flag set to old, once set to new. A **flip journey** also passes. In it, a conversation with a queued original, an active goal and a retained return flips old → new → old, export/verify is clean both ways, and a human stop during the flip aborts it and leaves the conversation where it was (R2, R3). The flip journey also injects a human message and a late return exactly at the owner change, and crashes the process on each side of it; outcome, also on the way back: every original kept, at most one execution of each, one writer at every instant. J16 runs with a flip at the correction. |
| **M5** | Per conversation: export/verify, the isolated restore check (§2) and the live exchange. Per batch of moves (by body): the release in use has M4 green, and a second body can go on with its previous release during the canary. In the seven days after each batch, an incident on a moved conversation pauses further batches; the maintainer classifies it against A.2, A.2.1 and A.2.2; if it is in a class the new engine claims to remove, or a new class, the affected conversation rolls back through R3 (or the set of conversations that share the proven cause) until a fix and its regression test land. |
| **M6** | Deleting old code keeps every remaining journey green against the new engine alone. A journey is removed only with a *drop* mechanism (rule 4). |

## 3. Evaluating the mechanisms

Before anything is moved, each mechanism gets one row in an inventory, measured
from the live stores and logs of every body (M0):

- **Used?** Calls, rows or events in the last 30 days, per body.
- **Which continuity item does it serve?** C1-C12, or none.
- **Incident cost.** Incidents attributed to it (appendix A.2 and the earlier
  audits).

**Criterion.** Gateway exists to implement Daimon Matrix. A mechanism stays
only if it is required for Daimon Matrix to be viable as specified by the
[foundation](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/foundation/daimon-matrix.md) and the normative
specifications: [Tribe conversation](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/tribe-conversation.md),
[Tribe membership](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/tribe-membership.md), the mailbox
([cutover runbook](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/runbooks/mailbox-cutover.md)), identity and
embodiment ([identity continuity](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/identity-continuity.md),
[embodiment labels](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/embodiment-labels.md)) and the continuity
contract above. Each verdict cites the clause it serves; a mechanism that
serves no function is dropped.

Verdict per mechanism: **keep** (required, used, cheap), **rebuild** (required,
but its shape causes incidents) or **drop** (serves no required function, or is
unused). The verdicts are engineering decisions, taken by the daimon that
maintains Gateway together with its reviewers against this criterion. Only a
change to what a daimon is, how beings relate, or whom something belongs to
goes to the paired human. A dropped mechanism is deleted, not migrated. If someone depends on
it, the inventory names who and what replaces it for them.

**M0 result (measured 2026-12-11).** Every body's journal was read without
writing: ITACA, Emma, Oliva, Eko, Pixin, Calipso, C-137 and Noodles. The
inventory, the evidence per mechanism, the gaps and the open questions for the
adversarial review are in [core-m0-inventory.md](core-m0-inventory.md). Its
verdicts, as corrected by the adversarial review of 2026-12-11 (inventory §7),
supersede the first reading below. In summary:

| Mechanism | Verdict |
|---|---|
| G1 Human originals, ingress order and receipts | **rebuild** (first reading said keep) |
| G2 Answer delivery and projection to surfaces (results, delivery parts, message bindings, topic publications) | **rebuild** |
| G3 Sessions, turns and native session binding | **rebuild** (as first reading). Until A.3 exists, the harness of a conversation is resolved from the adapter's effective binding; if that evidence disagrees with the journal, the discrepancy is recorded and the conversation is held before its move |
| G4 Continuity seeds on harness change | **keep** the seed (core `open(seed?)`), carried with identity, state and receipts and never consumed by a provoked turn; **drop** codex_project_lineage and claude_model_activations (unused on 8 bodies) |
| G5 Workspace and relocation | **rebuild** as the required adapter operation `relocate` |
| G6 Project checkpoints in Gateway | **drop** the empty Gateway store; the checkpoint is the project revision plus the work record, and the proof that they recover where and how to continue stays (M1 B5 checkpoint case) |
| G7 Goals | **rebuild** (as first reading) |
| G8 Bounded goal delegation (a scoped, revisioned grant to change another session's goal) | **rebuild** |
| G8b Goal retries | **drop** |
| G9 Stop: global admission epoch, per-input epoch capture, per-conversation stop | **rebuild** per-conversation stop as `interrupt` plus durable pause; the global epoch and the per-input epoch capture are dropped. A pause of everything for a time, ordered by the person, is apart (`docs/session-stop.md`) |
| G10 Heartbeat and attention returns | **rebuild small** as a module (as first reading) |
| G11 Matrix inbox, mailbox and Tribe publication (C6) | **keep** as a module over core events; **drop** interaction_matrix_results (unused) |
| G12 Old Tribu attention socket | **drop, conditional**: removed only after J9's Tribu outcomes run on the effective membership path and the configured callers are checked |
| G13 Nexus execution route (requests, receipts, executions, bindings) | **drop** |
| G13b Ingress context capture and target validation (the perspective captured with an original, rechecked against speaker and topic at dispatch) | **rebuild** as a field of the Original, set at reception |
| G14 Static target and arbiter lists | **drop** |
| G15 Provider fallback | **drop** (as first reading) |
| G16 Quota refusal and provider exhaustion | **rebuild** as Result `refused_before_work` and a `probe` field |
| G17 Harness admission and routing (today: Codex-versus-portable paths and per-harness × surface admission) | **rebuild** as one admission and one adapter contract routed by declared capabilities; the duplicate paths are dropped |
| G18 Steer of a running turn | **rebuild** as one queue rule with attempt ids; the per-kind, per-harness and per-mode rules are dropped |
| G19 Per-turn Matrix body-status check | **rebuild**: last verified binding, asynchronous recheck; with none nothing is signed as that body and the conversation goes on (ruling of 2026-12-24) |
| G20 Session requests, consultations, handoffs and arbiter | **rebuild** as A.3 Consultation |
| G21 Workflows (fan-out from the general to topics) | **drop** as a separate mechanism for new work; its function is a set of Consultations. Before a conversation with an "active" workflow moves, its pending obligation, return recipient and what was already delivered are carried, or its closure is shown; a late return satisfies the original obligation once |
| G22 Conversation creation, enrollment and fork | **keep** as core "create conversation" (with optional seed for a fork); tables rebuilt |
| G23 Human tasks | **rebuild** as a module with an age bound |
| G24 Questions and clarifications | **drop** the mechanism; historical questions and answers are carried as history |
| G25 Voice originals and live context | **rebuild** live context as a voice module with a size bound; the voice original is kept as an Original attachment with its transcript |
| G26 Observer and activity cards | **rebuild** as a bounded projection module (as first reading) |
| G27 Integrator stream | **rebuild** as a consumer of the core event outbox; drop the table |
| G28 Team board | **drop** |
| G29 Merge | **drop** |
| G30 Repetition guard in Gateway | **drop** from Gateway; the core bounds the turns that do no work and the automatic ones (A.3, #1636) |
| G31 Failure supervision (failure storms, circuits, silence) | **rebuild** as an alert producer module fed by Result events |
| G32 Artifacts and publications | **keep** as a module; audience becomes a per-audience projection |
| G33 Instance lease (one writer per store) | **rebuild** as one writer per native session plus Hold |
| G34 Scoped maintenance and native writer holds | **rebuild** as A.3 Hold (renewable lease, orphan recovery) |
| G35 Audit log | **rebuild** as the event outbox with an age bound; drop observation-only actions |
| G36 Paired human and participants | **keep**: one paired human per conversation |
| G37 Titles, topic catalog and attachments collector | **keep** as conversation attributes and Original attachments |
| G38 Telegram transport and commands | **keep** as a transport (TeleDaimon absorbed, §9); command names are mechanisms |
| G39 Owner socket and control commands | **rebuild** as typed CLI and MCP operations |

First reading (2026-12-08, inference, not measurement; superseded by the M0
result above):

| Mechanism | Likely verdict | Why |
|---|---|---|
| Human original delivery and receipts | keep | It is C4 |
| Native session binding | rebuild | C3, but shaped around `codex_thread_id` (observed, A.1) |
| Goals | rebuild | C5; today split across several store files and Codex-specific paths |
| Heartbeat | rebuild small | Serves attention, not continuity; incidents F1, F2 |
| Provider fallback | drop | Breaks C3 (splits a conversation across providers, lost an image) |
| Global Stop by admission epoch | drop; per-conversation stop is C8, and `/stop all` is a pause that ends by itself, with no epoch (`docs/session-stop.md`) | Fenced every conversation for most of an hour and left the heartbeat dead for hours |
| Static target lists | drop | Reachability comes from signed membership (C6) |
| Codex-versus-portable duplicate paths | drop the duplicate | Two copies of most features |
| Per-turn Matrix body-status check | rebuild: last verified binding, asynchronous recheck; fail closed with none | C1, but checked on every turn it stopped turns when the host was slow (F11) |
| Steer eligibility per input kind, harness and mode | drop; one queue rule | C4; three separate rules failed the same day (F13) |
| Answer target and visibility from turn declarations | rebuild on the original | C4; answers lost or misaddressed on three paths (F14) |
| Activity status cards on the shared bot | rebuild as a bounded projection | Serves visibility; its edits blocked replies for nine hours (F15) |
| Per-harness × surface admission | drop | One admission |
| Observer, workflows, voice, live context, dialogue, team board, integrator stream | measure | 50,000+ lines; kept only with a user and a C-item |

The decisions already taken on 2026-12-08 stand as inputs, delivered by their
own pull requests and not by this plan: no automatic cross-provider fallback
(#1440), global Stop disabled until it is bounded (#1454; it is since the ruling of 26 December 2026, `docs/session-stop.md`), static lists replaced
by live pointers (the Matrix live-query change).

## 4. The target

Small enough to read in a day (budgets in A.5).

- **Core** (≤ ~10k lines): conversation, session, original, queue, turn,
  result, goal; hold, per-session controller, event outbox (A.3).
  Invariants: one writer per native session; harness never in an address or a
  routing key, and never taken from a default; no captured epochs; human
  originals ahead of module work, on ingress and on every surface's write
  budget; C4; an outcome is written once and a proven fact is never relabeled
  `uncertain`; every original carries its return address and answer
  obligation with exactly one owner; one steer rule for every input kind, and
  the same attempt states for steer as for submit; no native continuation
  without the current goal revision, no pause and no pending human original;
  one owner and revision per conversation, changed only by a conditional
  write; no module on a turn's
  critical path; every retained record has a size or age bound, and a
  reservation ends at any terminal phase (A.2.1).
- **One adapter contract** for every harness, Codex included (≤ ~1.5k lines
  each), routed by declared capabilities (A.3).
- **Modules** only for mechanisms that survived §3, each ≤ ~3k lines, using
  events, propose, hold and registered controls; never core tables.
- **Transports** (Telegram, web, Matrix) as ingress plus projections.

## 5. Milestones

Conversations move one at a time from the old engine to the new one, carrying
their continuity bundle. Every milestone is **not started, gated on the start
condition (§0)**; its work items live in the maintainers' work record.

| Milestone | Work | Exit criterion |
|---|---|---|
| **M0 Inventory** | Fill §3 from every body's store and logs through snapshots or read-only transactions (no owner-socket or store writes; counts only) | Keep / rebuild / drop list with a spec clause per verdict, reviewed adversarially; parity baseline J1-J15 recorded (§2.1) |
| **M1 Continuity export and verify** | `gateway continuity export` / `verify` against today's Gateway (§2); bundles within the build-storage floor; J1-J4 and J7 ported to engine-neutral assertions (§2.1) | Export and verify clean for every conversation of one body and after every journey run; runbook R1 written |
| **M2 Core, reference adapter, conformance suite** | Core (A.3) beside the old code, not wired into production; fixture backend; suite (A.4); the test entry for journeys (§2.1); engineering standard (§7) in CI | Reference passes the suite; M2 gate of §2.1 green; sizes reported (A.5); runbook R4 written |
| **M3 Adapters in use** | Claude (one adapter with modes), Codex behind the contract, the ACP family the inventory names | Each passes the suite, the M3 gate of §2.1 (parity soak on its route) and holds its budget |
| **M4 Engine flag** | Every entry point (Telegram, web, Matrix and mailbox, A2A, session requests, controller, heartbeat and alert producers, owner socket) resolves the owning engine from one per-conversation flag; per-conversation stop in the new engine | Every engine-dependent journey green with the flag on each engine and the flip journey green (§2.1); runbooks R2, R3 written |
| **M5 Move conversations** | Order: test, then review topics, then an ordinary topic, then the maintaining daimon's own general, then the rest by body; an exchange through DaimonApp with Telegram disabled is checked before the general moves | Every conversation on the new engine, each with a clean verify and a live exchange; C9-C12 checked live |
| **M6 Delete** | Old engine deleted after seven days with no conversation on it; its tables one release later; *drop* mechanisms never ported | Sizes reported against budgets (A.5); no `Harness::` branch outside adapters |

Measures: conversations moved; verify discrepancies (target zero); lines
remaining (A.5); incidents per class.

### 5.1 Procedures (runbooks)

Each is written as `docs/runbooks/core-*.md` in its milestone and is the only
supported way to do the step.

- **R1 Export and verify** (M1). Snapshot read, export, verify against the
  owning engine, record the result and any proportional loss (§2) in one line.
- **R2 Move a conversation** (M4). All ingress of the conversation goes to
  **one durable ingress journal** during the handover; neither engine accepts
  an original except from it. Place a hold; wait for rest (no running turn,
  no submitting original, native goal continuation suppressed); for an
  adapter that declares `external_writer`, obtain the adapter's evidence that
  the external writer has yielded (a quiet console is not evidence); without
  that evidence the conversation stays on its current engine. Export; record
  the journal position up to which the outgoing engine received originals;
  import; verify; then change **owner and session revision in one conditional
  write** (it succeeds only if owner, revision and journal position are still
  the expected ones). The incoming engine takes originals from that journal
  position on; anything after it is never seen by the outgoing engine.
  Release the hold; live exchange. A human stop at any point aborts and leaves
  the conversation where it was. A crash at any point leaves exactly one owner:
  the one the conditional write names.
- **R3 Roll back a conversation** (M4). The same procedure in the other
  direction: hold, external-writer evidence, export from the engine that owns
  it now (including what it accepted after the flip), journal position,
  import, verify, conditional flip back, release, live exchange.
- **R4 Adapter conformance** (M2). Build the adapter, declare its capability
  profile and contract version, run the suite for that profile, record the
  result; an adapter serves no conversation before it passes.

## 6. Risks to continuity this plan must handle

1. **Cross-body takeover.** Another body of the same being taking a
   conversation is a continuity event: the bundle carries the native archives
   (native stores are local to a body), and a fence across hosts enforces the
   one-writer rule before import. A previous body is not assumed gone because
   a lease expired: while it can still write, the new body does not take the
   conversation (J9).
2. **A second writer of a native session** (capability `external_writer`) is
   reported as an attributed original. It is seen only after the fact, so a
   move requires the adapter's evidence that the writer yielded (R2). No
   production adapter declares it: the Claude profile `console` did, and was
   removed because the Agent SDK is the one way for Claude (#1628); it is last
   in commit `1ad13562` (#1722).
3. **Native sessions the new adapter cannot resume:** seed plus archive; the
   live proof checks that the daimon still knows what it was doing.
4. **Multi-human conversations:** if M0 finds any, the conversation record
   carries participants, not one human.
5. **Memory** lives in DMK outside Gateway; the plan never touches it, and the
   live proof checks that recall still works from the moved conversation.
6. **Holds** are renewable leases with orphan recovery, so a crashed step cannot
   leave a conversation stopped.
7. **Shared disks:** archives are compressed; the old engine's outputs are
   deleted after each body's move. Every store of the new code states a size
   or age bound in its pull request: observation and journal data by age,
   contractual history (originals and their receipts, signed events, native
   archives) against a stated storage budget per body, reported with the size
   budgets (A.5) (F12).

## 7. Engineering standard

The new core, its adapters and its modules are written to be maintained for
years and to be merged with other projects. Every rule below is checkable, and
most are enforced in CI from M2 on. They apply to new code; old-engine code
is deleted, not brought up to them.

1. **Boundaries.** The core is its own crate (`daimon-core`) with a documented
   public API (`#![deny(missing_docs)]`); adapters and modules are separate
   crates or packages that depend only on that API and the adapter contract.
   CI checks the dependency graph: no module imports another module's internals
   or reads core tables; no adapter is reached except through the contract.
2. **No duplicated logic.** A duplication check (for example `jscpd` or an
   equivalent token-based tool) runs on every pull request over core, adapters
   and modules; duplicated blocks of 50 tokens or more are reported,
   informative and not blocking (reviewers act on them). No harness name
   appears outside its adapter (checked by grep in CI; blocking).
3. **Typed protocols and errors.** Every message of the adapter contract and
   every core API call is a versioned, typed schema (Rust types, with JSON
   Schema generated for non-Rust adapters); no stringly-typed commands or
   free-text matching of reasons. Errors are typed enums with their cause chain
   kept (`thiserror`-style); `unwrap`/`expect` only in tests.
4. **Lints and formatting.** `cargo fmt --check`; `cargo clippy -- -D warnings`
   (already in CI today) plus `clippy::pedantic` for the core and adapter
   crates, with any allowed lint listed in one place with a reason;
   `#![forbid(unsafe_code)]` in the core, adapters and modules. Python and
   JavaScript adapters use their formatter and linter with warnings as errors.
5. **Tests.** One test per core invariant and per continuity item it can check
   in code; the adapter conformance suite (A.4) for every adapter; property
   tests (`proptest` or equivalent) for the queue, original and turn state
   machines, covering arbitrary interleavings of submit, steer, interrupt,
   crash, restart and lost outcome. From M2, every incident fix adds a
   regression test for its class.
6. **Decisions are recorded.** Each architectural decision is an ADR in
   `docs/adr/` (context, decision, consequences, status), including the ones
   this document already makes; superseded ADRs stay, marked superseded.
7. **Versioning.** The adapter contract and the core API follow semantic
   versioning; an adapter declares the contract version it implements and the
   core refuses an incompatible major. Breaking changes need an ADR and a
   migration note.
8. **Licensing and dependencies.** The repository stays MIT. New dependencies
   must have a permissive licence compatible with MIT and Apache-2.0
   (no copyleft in the core); `cargo deny` (licences, advisories, duplicate
   versions, sources) and the equivalent for npm/pip run in CI. Each new
   dependency is justified in its pull request.
9. **No host specifics in code.** No host names, user paths, account names,
   tokens or secrets in code, tests or fixtures; everything host-specific comes
   from configuration or the receiving body's bindings. CI scans for secrets
   and absolute home paths.
10. **Size budgets** (A.5) are reported on every pull request and are
    informative. Blocking checks are the crate boundaries, the typed contract
    and the behaviour tests: they measure continuity, line counts do not.
11. **Review.** Every pull request to the core, the contract or an adapter gets
    an independent adversarial review before merge, recorded in the pull
    request with its findings and how each was resolved.

## 8. Decisions and checkpoints

- **Completeness of C1-C12** is reviewed by the designated reviewer at the plan's
  checkpoint; anything added there becomes part of the contract.
- **Mechanism verdicts** are decided by the maintainers against the §3
  criterion; only questions of what a daimon is, how beings relate, or whom
  something belongs to go to the paired human.
- **Order of moves:** test and review conversations first, then an ordinary
  topic, then the maintaining daimon's own general conversation, then the rest
  by body.

## 9. Fleet scope: every component

The same plan applies to every component of the fleet: the start condition
(§0), the continuity contract C1-C12, the engineering standard (§7) and size
budgets in the spirit of A.5, each component stating its own. This document
stays the single plan, with the Gateway detail above; it lives here rather
than in daimon-matrix so that one review thread holds it, and a pointer is
added in daimon-matrix when the plan starts.

**M0 for each component** records, with the §3 criterion: the Daimon Matrix
function it serves (citing the foundation or normative spec clause), its size,
its duplication (inside it and with other components), and what can be
deleted. Verdict: **rewrite**, **clean** (keep the shape, delete and simplify)
or **keep**.

| Component | Function (to be cited in M0) | Size today (approx., local checkouts) | Likely verdict (inference) |
|---|---|---:|---|
| DaimonApp / DaimonGateway | Conversations, originals, harness sessions (this plan) | 187k Rust + 23k adapters | rewrite (first) |
| TeleDaimon | Telegram surface | 5k in DaimonApp | absorbed as a surface adapter of the new core |
| daimon-matrix | Protocol and spec reference: identity, membership, messaging | 279k | adjust, not rewrite without a strong reason |
| daimon-cluster | Bodies, resources, fences, observed effects | 122k | measure |
| daimon-memory-kit (DMK) | The being's memory | about 31k | measure |
| daimon-home | Home publication and access check | 3k | keep or clean |
| holodeck | Shared places, projection of homes | 82k | measure |
| proyeccion | Projection | 17k | measure; overlap with Home and Holodeck |
| Skills | Shared skills | 6k | clean |
| daimon-deploy | Release, canary, rollback | 3k in DaimonApp | clean |
| daimon-alerts | Durable incidents and attention | 3k | keep or clean |
| Matrix runtimes (body hosts) | Running bodies on each host | M0 | measure |

**Order:** Gateway first (M0-M6 above). Each other component then follows its
own M0 (inventory and verdict) and, for *rewrite* or *clean*, its own
milestones under the same gates, one component at a time. Every component's
work items are in the maintainers' work record, gated on the start condition.

## 10. Review log

### 2026-12-11: adversarial-constructive review of the merged plan (`4b6127a9`)

Reviewer: SabioGPT (Astra), consultation from the maintaining daimon; the
review is a design and code reading, with no controls exercised on live
sessions. Its recommendation: start M0, M1 and an isolated M2 prototype now,
keep the current conversations on the current engine, and fix five points of
the contract before the new engine serves a real conversation. All five
blockers are adopted; each answer names where.

| # | Point | Decision | Where |
|---|---|---|---|
| B1 | Engine handover race: an original arriving between verify and flip has no defined owner; a quiet console does not stop a later external write | Adopted: one durable ingress journal during the handover, journal position recorded, owner and revision changed by one conditional write, adapter evidence that an external writer yielded (else the conversation stays), flip journey with a late human message and late return at the flip and a crash on each side | R2, R3 (§5.1); §6.2; M4 gate (§2.1); §4 invariants |
| B2 | Steer has no attempt id and only `accepted`/`declined`; native result and human-visible delivery can be confused | Adopted: stable attempt id and the same *not sent* / *incorporated* / *exposed, unconfirmed* states for steer and submit; late acknowledgement adds evidence to the same attempt; *Delivery* per destination and per part, separate from *Result*; lost steer and last-part acknowledgements tested with a restart | A.3 (Queue, Result, Delivery, `steer`); A.4; J1, J3; M1 gate |
| B3 | "Inherited" answer obligation leaves its owner ambiguous across consultations; audiences can differ | Adopted: one owner of the promised answer; *Consultation* carries the reference, effective author, return destination and visibility, and its result closes only the consultation; per-audience projection; arbiter scope preserved; Claude → Codex and Codex → Claude tested, including return after the initial turn closed | A.3 (Original, Consultation); F14 core rule; J4; M3 gate; §4 |
| B4 | A well-kept goal can still relaunch the loop of 2026-12-08 between two continuations; C8 is promised while `interrupt` is optional | Adopted: before every native continuation the current goal revision, no pause and no pending human original are checked, and the human original goes first; durable pause across restart and lease expiry; repetition/spend brake stays in the adapter; `interrupt` required natively or by a proven equivalent before serving a conversation that promises C8; combined J5/J7 sequence | A.3 (Goal, `goal_sync`, `interrupt`); A.4; J5, J7; M1 gate |
| B5 | Export and verify written together can agree on the same omission; proportionality could drop a contractual item; §3 measured against C1-C8 | Adopted: isolated restore against an expected result built from the test's originals (voice and attributed transcript, attachment opened, paused goal with spend, pending consultation, project, revision, checkpoint recovered, workspace); proportionality only for rebuildable caches and projections; a contractual loss stops that conversation's move; references now C1-C12 (§3's inventory tables are filled on their own branch and not touched here) | §2; M1 and M5 gates; §3 wording; §8 |
| I1 | Each start condition should block only the operation it protects; isolated work can start now | Adopted. §0 maps each condition to the operations it blocks; M0, M1 and an M2 prototype need none. M5 moves an ordinary topic before the general and checks a DaimonApp exchange with Telegram disabled; a second body keeps its previous release during the canary; an incident rolls back that conversation or the set sharing the proven cause | Status; §0; §5 M5; §8; M5 gate |
| I2 | Quota exhausted after acceptance or after a tool ran is not covered | Adopted: kept as reconciliation, not `refused_before_work`; the original never re-enters as a first attempt | A.3 (Result); J12 |
| I3 | A slow Matrix host or an isolated body: local dialogue may continue, delivery to the Tribe still needs current audience and permissions; lease expiry does not prove the previous writer is gone | Adopted | J9; §6.1 |
| I4 | Size budgets and the 50-token duplicate check measure volume, not continuity; M1 contradicted M0 by requiring known failures to pass on the old engine | Adopted: budgets and duplicate detection informative; boundaries, typed contract and behaviour tests stay blocking; M1 requires the M0 baseline result for each journey | §7.2, §7.10, A.5, M2 and M6 exits; parity rule 2; M1 gate |
| I5 | First deliverable: DaimonApp with Telegram off, an arbiter consultation, a human correction while waiting, one complete answer at the promised place; again with a lost acknowledgement and an engine flip at that instant | Adopted as journey J16 (M2 through the test entry; M4 with the flip) | §2.1 |

The full review is kept in the maintainers' private operations record.

## Appendix: kept from the earlier draft

### A.1 Code size by area

Line counts from `git ls-files` + `wc -l`; each Rust file is assigned to the first
matching area by file name, so the split is approximate (±10 %) but the
proportions hold.

| Area | Lines | Share of `src/` |
|---|---:|---:|
| Inputs, turns, originals, delivery, store/app shells (core candidates) | 29,700 | 16 % |
| Observer, creation, workflows, session/conversation requests | 27,400 | 15 % |
| Voice, live context, dialogue, questions, foreground, integrator stream | 26,300 | 14 % |
| Routing, routed portable inputs, rollout continuation, takeover | 20,000 | 11 % |
| Matrix, Tribe, Nexus, coordination graph, team board | 12,200 | 7 % |
| Publications, presentation, projections, artifacts | 11,800 | 6 % |
| Heartbeat, alerts, silence supervision | 11,500 | 6 % |
| Codex app-server and history (in-process harness) | 9,600 | 5 % |
| In-source tests | 9,000 | 5 % |
| Goals (controls, retries, recovery, delegations, Codex goals) | 7,300 | 4 % |
| Telegram transport and commands | 6,500 | 3 % |
| Workspaces, migration, checkpoints, scoped maintenance | 5,200 | 3 % |
| Quota, provider fallback, limits, models, accounts | 5,100 | 3 % |
| Stop and interrupt | 2,400 | 1 % |
| Other | 3,000 | 2 % |
| **Rust `src/` total** | **186,900** | |

Outside `src/`: adapters 23,200 (Claude 16,500; ACP/Goose/Qwen/MiniMax 4,400;
Muse 1,300; Antigravity 600; Home publisher and shared helpers 400), dashboard
(Python + web) about 30,000, scripts 12,700, tests 74,800. Repository total
about 335,000 lines (`.rs .py .js .ts .mjs .sh` files).

Structural facts (observed): Codex runs in process while every other harness is
a "portable" worker (`Harness::is_portable()` is `!Codex`), so most features
exist twice (`store/routed_portable.rs` alone is 8,600 lines);
`sessions.codex_thread_id` (Codex ids only) appears 424 times in 67 files of `src/`,
including heartbeat ownership checks; about 350 `Harness::<Variant>` branches;
features join core tables directly in single SQL statements;
`admission_epoch_on` has 42 call sites in 21 files; `matrix_targets` is a
static list of at most 16.

### A.2 Failure classes of 2026-12-08

| # | Observed failure (2026-12-08) | Class | Structural cause |
|---|---|---|---|
| F1 | Heartbeat stayed `binding_retired` for 17 h after a released global Stop; alert attention delivered nothing (#1450, #1454) | Captured epoch | Producer captured the admission epoch; Stop advanced it; nothing re-arms |
| F2 | Heartbeat review refused inside a Claude delivery turn until #1413. In code, a general without a Codex thread gets no heartbeat (`app/heartbeat.rs:344`) and the Claude-delivery freshness check still requires `s.codex_thread_id` (`store/heartbeat/executions.rs:118`) | Codex-specific ownership | Heartbeat ownership expressed as `codex_thread_id` joins; that column holds only Codex ids (`store/execution.rs`) |
| F3 | Codex quota exhausted → automatic Claude fallback → back to Codex at reset → new Claude session; one conversation split across providers; image lost on the fallback (#1440, #1396, #1333) | Cross-provider fallback | Provider choice made per quota window inside the turn path, not by the conversation's owner |
| F4 | A raw `all` on the owner socket fenced every owned conversation for 51 min; plain-string `confirm`/`origin` still accepted (#1403, #1454) | Global Stop | Stop implemented as a global admission epoch every feature reads |
| F5 | Deploy canary refused 26× "Claude requires the paired Interaction actor"; app messages refused "Claude route accepts plain text" (#1395, #1443); voice delegation of a Claude general ran on Codex (#1442) | Per-harness entry paths | Each surface × harness pair has its own admission code |
| F6 | Controller calls (`session_request`, `session_goal`, `inputs`) failed from Claude general turns (issue #1409, fixed by #1413; #1396); a session could not clear its own goal outside a Gateway turn (`NO_TURN` in `code-mode-mcp.py`) | Controller only inside Gateway turns | Controller authority derived from "the current Gateway turn", not from the session |
| F7 | Matrix targets, quota-resume topics and harness per target come from static lists; "a topic list never covers the general" (#1439) | Static lists | Reachability and policy keyed on enumerated names |
| F8 | Workspace commit moved Gateway's directory but not the Claude console's (#1445); usable Claude slot reported as "no capacity" after scope drift (#1425) | Per-harness side state | Harness-specific state outside the adapter boundary |

### A.2.1 Failure classes of 2026-12-10

Ten pull requests merged on 2026-12-10 fixed eleven failures on the old
engine. Some of the failures began earlier; the dates are in each pull
request. Each fix patches one path. The class is the reason the same shape can
come back on another path, and the "Core rule" column says how the core (A.3)
leaves it no place to happen. The rule's core-level regression test is part of
M2, and the journey (§2.1) that exercises the class follows it. The first
column reports what each pull request observed, and marks what it only
inferred; the class is our reading.

| # | Failure fixed on 2026-12-10, and its fix | Class | Core rule (regression test, journey) |
|---|---|---|---|
| F9 | A workspace migration of the integrating (general) conversation, served by Claude, planned `codex`: the plan took its harness from the topic's portable route and fell back to `codex`. It moved only the Codex thread. The Claude console then refused every turn of that conversation with `console_workspace_mismatch` for about 30 hours (DaimonApp #1503: refuse before any change) | Harness taken from a default | The harness is a field of the session record, changed only by `select_harness`. There is no default harness. `relocate` is a required adapter operation, settled only when the adapter confirms (A.3). Test: relocation of a session whose adapter has not confirmed is never settled. Journey J8 |
| F10 | A first heartbeat return failed before any native write and was settled `retained_unsent`. A later generic settlement relabeled it `uncertain`. Nothing could settle it after that, and one pending return blocked every new attention batch of that conversation (DaimonApp #1510: keep the known unsent receipt; owner resume settles a mislabeled one) | Settlement overwritten by a weaker label | An outcome is written once, by the single terminal `outcome` event. A proven fact (`refused_before_work`, `retained_unsent`) is never replaced by `uncertain`, and `uncertain` means only a missing outcome after exposure (A.3). Test: property test over settlement order. Journey J6 |
| F11 | Every turn start asked the Matrix host for the body's status. When the host missed its deadline, a heartbeat turn failed after 30 s without being submitted (DaimonApp #1509: proceed with the body last authenticated for the exact being and embodiment; a refusal by the host still stops the turn). Probably (inferred, not tied to this turn in either pull request) the host was slow because of F12(a) | A module as a synchronous precondition of a turn | No module sits on a turn's critical path. `open` uses the last verified signed binding for the exact being and embodiment, and a fresh Matrix check runs asynchronously. With no verified binding yet, `open` waits for the first check and fails closed if it gets no answer. A typed *refused* result fences the session; *unavailable* only degrades the module's tools and is shown (§7.3). The harness's standing-identity readback is a separate `open` precondition, once per session revision. Test: a turn starts and completes with every module stalled; a refusal fences. Journey J9 |
| F12 | (a) The Matrix ledger kept every completed signed response of observation calls (`runtime.status`, `messaging.inbox`) forever, about 100 MB per day per body, until status calls ran past every client deadline (daimon-matrix #624: bounded pruning of completed observation rows). (b) The ASR cache charged every unconfirmed transcription job a full 32 MiB reservation forever; two uncertain provider calls and one legacy-helper job filled the budget, and every later voice clip failed in about a second (DaimonApp #1518) | Retention without a bound | Every retained record has a size or age bound, completed records included. Contractual history (originals and their receipts, signed events, native archives) is counted against a stated storage budget (§6.7). A reservation charges only retained bytes and is released at any terminal phase, `uncertain` included. Test: a run with many records, settled and unsettled, stays within its budgets. Journey J14 (and J9 for the Matrix side) |
| F13 | (a) After a goal turn published a live reply, later human messages were refused as steers and stayed queued for about eight minutes. Because they were kept out of the turn, its final answer quoted a steer from four hours earlier (DaimonApp #1513). (b) A voice clip steered into a Claude topic only under one negotiated voice mode, and never into the Claude-served general conversation (DaimonApp #1518) | Steer eligibility decided per input kind, harness and mode | One steer rule in the queue: a human original for a session with a running turn is offered through `steer` if the adapter declares it. `declined` leaves it queued. Input kind and surface do not matter once the original has text. Only the turn's own final outcome closes it (A.3). Test: conformance case per input kind. Journey J3 |
| F14 | (a) An answer returned through a handoff continuation covered only the return and was classified internal, so the human never got the promised answer (DaimonApp #1517). (b) A late packet of web originals kept the topic as its origin with no message, and neither surface showed it; four answers stayed unsent between 2026-12-06 and 2026-12-08 (DaimonApp #1519) | Answer target recomputed per path | Each original carries its return address (surface, conversation, message) and its answer obligation from reception, with exactly one owner; a continuation, handoff or consultation carries a reference to it, not a copy (review log B3). A result's target and visibility derive from the originals it covers, never from a turn-local declaration (A.3). Test: every covered original gets exactly one answer on its own surface. Journey J4 |
| F15 | The Activity observer kept 12 idle status cards on the same Telegram bot that carries the being's replies. Their text had a minute clock, so (inferred, no Bot API meter) each was edited about once a minute. A flood limit of about nine hours blocked the replies too (DaimonApp #1502: bot-wide cooldown, bounded automatic share, coalescing; the listener's side remains open in DaimonApp #103) | Shared surface budget without an owner | A transport owns one write budget per surface account. Human-visible replies come before module projections. A module's projection gets a bounded share and coalesces, and a rate-limit answer stops every writer of that account. Test: projections at saturation never delay a reply. Journey J13 |
| F16 | A harness upgrade stripped credential variables from the processes it launches for hooks. The loop guard's decider then ran without its seat-proxy placeholder and was refused (DaimonApp #1506) | Adapter depends on the harness's ambient environment | An adapter receives everything it needs (routes, placeholders, identity) explicitly from the core or its own configuration. A harness version change re-runs `probe` and the adapter's conformance profile before the adapter serves again (R4). Test: the fixture harness strips the environment of every process it launches, and a version change triggers `probe` and the profile run. Journey J15 |

Recurrences of earlier classes the same day: F9 is also F8 (per-harness side
state) and F2 (Codex as the implicit owner). F13(a) was also seen as a wrong
quote; #1513 kept the quote rule, because the quote was wrong only while the
newer messages were kept out of the turn. F11 and F12(a) are probably one
cause chain across two components; the Matrix half is daimon-matrix's own work
under §9.

### A.2.2 Failure class of 2026-12-14

The 00:52 UTC restart of the native-session service on one host stopped every
process in its cgroup. Among them were tmux sessions of a bench from
2026-11-04, a profiling stack (`matrix437-core-profile`) and qualification
daemons from 2026-11-22. None was in use, and nothing had recorded who owned them
or until when. A census of the same host found about 190 failed transient units
left behind by earlier work. The restart was the only cleanup path, and a restart
cannot tell owned work from lost work.

| # | Failure observed on 2026-12-14 | Class | Core rule (regression test, journey) |
|---|---|---|---|
| F17 | Long-running work (benches, profilers, qualification servers, tmux sessions) started from a shell inside another service's cgroup outlived its context by weeks; a restart of that service was what stopped it, and about 190 failed transient units stayed listed (host fix: `run-long` leases and the daily `process-gc` reaper, Skills computer-health) | Process without owner or expiry | Every process the core or an adapter starts belongs to a lease with an owner (the session) and an expiry, and runs in its own unit, never in the core's cgroup. `close`, a fence or an unrenewed lease stops it with a receipt; a restart of the core's service is never the cleanup path and never stops what a live session owns. Test: a fixture harness spawns a detached child; after `close` and after lease expiry no process of that session remains. Journey J17 |

F17 came after the M2 gate, which counts F1-F16. Its core-level regression
test lands with the adapter conformance suite in M3.

### A.3 Core objects and adapter contract

**Objects.** *Conversation* (today: topic): one owner, its human
participant(s), a workspace and a selected harness, changed only by an
explicit attributed `select_harness`. *Session*: `{conversation, harness,
native_session, revision}`; one current per conversation; a harness change
opens a seeded new session and archives the old one read-only. *Original*:
immutable input with author, surface, text, attachments, its return address
(surface, conversation, message), its audience, and its three receipts
(reception, incorporation, publication). Its answer obligation is set at
reception and has **exactly one owner**, the conversation that received it
(or the one it was explicitly handed off to); a continuation or consultation
carries a reference to it, never a copy of the obligation. A result is
addressed and classified from the originals it covers, and when it covers
originals with different audiences each audience is shown only the part
authorized for it (F14). *Consultation*: a request from one conversation to
another (an arbiter, another being's topic) carrying the reference to the
original, the effective author, the return destination and the agreed
visibility. Its result closes the consultation; the owner keeps the human
obligation until it delivers the corresponding answer. The consulted side's
scope is preserved: an arbiter stays limited to one answer, with no goal and
no forwarding. A chain keeps its human authority (#1634): the turn that
delivers a consultation's result consults the next hop under the authority
that opened the chain, the human original it refers to, or the goal a
human set (opened in its continuation, while that goal stays active at the
same revision and set by the same human), with that human as effective
author and that original's audience; only for that chain, never more. Only
the linked return of a consultation the conversation itself made carries
it: a consultation request that reaches a conversation gives it none, nor does
a request of a conversation on another engine (`Author::Session`, #1694),
which names the human original it stands on only as attribution. The human's stop of the
consulting conversation ends every chain it began in the stop's own write
(`chain_revoked`, kept across resume; an import merges both copies'
revocations whichever copy survives, and verify reports a missing one); a replaced, paused or
completed goal ends its chains; a later hop is refused `chain_revoked`. A
goal the conversation set for itself carries no human authority. *Queue*: per
conversation, human originals first; phases
`queued → submitting → accepted → answered`,
`retained_unsent` (retried by the core delivery loop) or `uncertain` (told to
the human, never sent again by itself; it holds the session only while the
worker that ran it lives, see below). Every attempt to
hand an original to the harness, by `submit` or by `steer`, has a stable
attempt id and ends in one of: *not sent* (proven), *incorporated*
(acknowledged), or *unknown* (it may have run and nobody can say); until then
it is *exposed, unconfirmed*. A late acknowledgement adds
evidence to the same attempt and never opens a new one. An original has one
attempt that can still answer it, its last: sending it again retires every
earlier one for good, and a late acknowledgement of those is kept on the attempt
and changes nothing else. *Turn*: one adapter
execution; at most one per session. A human original that arrives while a turn
runs is offered through `steer` when declared, whatever its kind (text,
quoted reply, voice transcript, file; an adapter whose steer can carry no file
declines one with files, and the next turn takes it, #1554); only the turn's
own outcome closes it to steering (F13). *What people write in a conversation
goes in two queues, each in the order it was admitted.* Into the running turn:
what is written where that turn answers (surface and audience), at once, also
while an earlier message for another place waits. Into the next turn: everything
else, of every surface, and between turns no message of a person passes an
earlier one. Where the adapter declares no `steer` there is only the second. A
message that waited is given, by whichever way it enters, with a note of what
the person wrote after it and was given before it, quoted. Only one with the
evidence of a read is said to have been read (its turn's `unread` and `heard`,
#1795): of one taken unread, or by a turn that was cut, refused or lost, the note
says that it is not known. A forward carries no note, for no word in it is to be
followed. A message whose
file is still read holds the later ones, of both queues, before they are
admitted; one that is retained, uncertain, declined by the running turn, or given
again after a pause of everything holds nothing, and what no person wrote neither holds nor is held. *Result*: `completed`,
`refused_before_work(reason, reset?)`, `interrupted` or `uncertain`, written
once; no later writer replaces a proven result with `uncertain` (F10). The
result describes the harness only. Its text is kept, returned, exported and
delivered whole (#1637): no hop of the core or its adapters shortens it; a
surface's length limit splits it into ordered parts. When the harness
stopped the answer before its end (an output or request limit, a refusal),
the adapter reports it beside the result (`stopped_early {reason,
can_continue}`, optional, contract 1.5), never inside the text. What the
worker declared is read from the authored text alone; then the status is
rendered for whoever receives the answer, as a notice of its own or after the
returned text, and only a limit is said to have more: the continuation handle
is the same conversation. `safety_stops` is the provider's filter stopping a
reply in a turn that went on by itself: its answer may be whole, and the
notice says so and asks for nothing. Stopped with no text, a consultation or a session
request returns the status, and a human original stays open with a notice that
says why. A notice about an original is for that original's audience only. Any bound added later must reach the receiver the same way.
*Files* (1.9, #1555): a completed result may name the files it made for whoever
asked, each `{path, name, media_type, bytes, digest, audience?}`. The core
reads each before it commits the outcome, only below the conversation's
workspace or the session's output directory, one name at a time and through no
link, not even where those directories are, and only if it has the declared size
and digest; it keeps the bytes in its
own store, in the outcome's commit, so nothing that happens to the workspace
later matters. What it took and refused of each declaration is written in that
same commit and stands for every destination, also a late one. An `audience` limits a file as it limits a part; without one it
is for the turn's one audience. Each destination gets a file once per turn and
digest, as a delivery of its own after the text, whose identity is written in
that same commit: a repeated or recovered outcome makes no second one. A file is
at most 50 MB, a turn sends at most 10 files and 100 MB, and what is refused is
told in one notice with the reason; a message that only had refused files for an
answer is left unanswered, not answered. Another conversation or session gets the
names only. A delivery nobody confirmed stays `uncertain`, is told once and is
sent again only by a person's decision; the bytes go when the last delivery that
needs them is published or dismissed and no steer may still be answered by that
turn. That question ends with the session's next turn: the steer is told so in
the same commit and left unanswered, and a later acknowledgement of it is
evidence only. The bytes are not part of a handover. The core and the adapter
hold the workspace and the output directory from when the session opens, and
follow no link below them, nor one that takes their place later.
*Delivery*: one per destination and per published part, with its own receipt;
a partially published answer is a delivery state (that delivery stays uncertain), not a result, and it never
stops the conversation from admitting originals or the human from stopping
it. A quota exhausted after acceptance or after a tool ran is not
`refused_before_work`: account, session, effects and observed spend are kept
and the attempt goes to reconciliation; rotation serves only the next eligible
work. *Goal*: a per-session record `{objective, revision, status, paused_by?,
budget?, accounting?, native_goal_ref?, updated_by}` that its session or the
human can change at any time; the core stores and mirrors it, and starts a
continuation of its own only where no stop hook asks for one. **Before every native continuation** the adapter asks
the core, and continues only if the goal revision is the current one, no
pause is set and no human original is pending; a pending human original goes
first. A human pause is durable: it survives restart and the expiry of any
operational lease. *Loop brake* (#1636): no conversation runs on by itself
without end, whatever its harness. The core counts, per conversation, the
turns nobody outside asked for since the last outside input: goal
continuations, and rounds of consultations opened by a continuation or by the
turn that answers a return. A harness without a native goal has no hook that
asks: there the core itself starts the goal's next continuation after each
completed turn, by the same check and count. Progress is judged by work: the adapter says with each `outcome`
whether a tool ran (`ran_tool`, optional; absent is unknown, never "no").
`idle_limit` (5) continuations in a row that ran no tool pause the
conversation, and one that ran a tool ends the streak. So do `quick_limit` (20)
in a row, each granted less than `quick_ms` (20 seconds) after the one before,
whatever they ran: a loop that asks the same useless tool each time looks like
work by its tool, but takes two seconds (2026-12-03, 12-08 and 12-09: 81 to
1,413 in a row; in the same weeks nothing else passed 15). A turn or a pause longer than
that ends the streak, so a wait is not held against it. Work the session left in the
background that ends is a new result, as a consultation's return is: the text
the session writes when it is woken (`late_text`) starts both counts again and
lifts a pause of these two, so the goal goes on with no human. It leaves the
backstops as they are. Codex is not woken by such work and says nothing: there
the pause stays, with its notice; so it does where a woken session writes no text. The rest are backstops:
`human_goal_limit` (500) continuations of a goal a human set, who leaves it
working on purpose, and `automatic_limit` (50) continuations of goals the
session set itself, or rounds of consultations. `automatic_limits` gives
another value by harness, and a conversation has that of the harness it is on;
an entry computes them from the account (core-rewrite-entry.md). Who lifts a
pause depends on what caused it, and the notice, the answer of `goal_resume`
and the alert say it in the same words: always a person (a message, or their
decision on the goal); for a spent chain of consultations also a module's
event, but no returned answer; for the other bounds also a new answer; for the
idle and quick streaks also background work of its own that ends; for turns
that were cut only a person. The session's `goal_resume` lifts none. At any of them the
conversation pauses: the reason is stored on it (`automatic.paused`) and on its active goal
(`braked`), and told once at its home; continuations are refused `braked`, a
return waits in the queue (served or steered only once the pause is lifted),
the goal keeps its status and nothing is dropped. With no human message yet
there is no home: the notice is kept and told at the first one. A
human message, a human's decision on the goal or a module's event starts the
count again and lifts the pause, when the original is `evidence` (#1823). An
original declares its wake class: `evidence` (the default, and every original
stored before the class existed) or `routine` (a heartbeat, a report digest,
a journaled alert or mailbox return). A routine original runs as its own
outside-asked turn, while the goal is braked too, and never resets the count,
lifts the pause or ends a goal's wait: the history that decides a goal's
resume looks through a turn that carried only routine originals, so a
quota after work, a provider's reset or the core's backoff
before it still holds after it, a restart, a renewal or a handover. A stop
hook is refused `waiting` (as for a goal's own wait, ADR 0010) while a human or reconciliation wait or an explicit future reset
holds; the core's own backoff after a refusal without a reset is not the
hook's wait unless routine attention ran since the refusal. A handover's import restores originals as history, never as arrivals, so an imported wait stays as it was; activation schedules a timed retry the history holds. Before a downgrade to a binary without the class, `/v1/health.rollback` names the goals whose wait sits behind routine attention: hold or pause them first. A Stop holds
routine originals as any other; a consultation's return does so for
continuations unless it repeats the previous return, and never for the rounds.
A round is charged to the turn that runs, once, whatever turn the call names;
a consultation opened while none runs is a round of its own, refused
`paused` once a bound is spent. Forwarding a question while serving it is no
round, so a conversation may do that for any number of separate questions. What
is bounded is the chain (#1679): each consultation keeps how many led to it
(`depth`), and after `consult_chain_limit` (5; a real chain is a few hops) the
next is refused `consultation_chain_too_long`. A request of another engine's
conversation (#1694) is one step of that chain; it is no outside input, and
waits for a pause to be lifted as a return does. It never shares a turn, so
its answer returns to that conversation alone. Nobody is paused, and the
questions under way are still answered. The outcome of a continuation that began
before the count started again (a correction reached it) is not counted. A
session neither replaces nor clears a paused goal (`paused`): the human
resumes it first. In a stopped or stopping conversation it neither consults
nor changes the goal at all (`paused`). The limits of the turn that runs (an
arbiter's) hold for every call of its session; its authority only for a call
that names it, and one that names an ended turn is refused
`stale_capability`. A long time is never counted against a conversation, so a
wait that runs no turn is never cut. A turn that waits inside is another matter: its deadline
(#1680) is independent of the brake and measures silence. Any evidence of work
(text, a tool, an acknowledgement, a controller call) moves it
`turn_deadline_ms` (30 minutes) forward, up to `turn_max_ms` (12 hours; never
below the first) for the whole turn. The adapter repeats `work`, with no spend,
about every 30 seconds while a tool runs or the model works without writing, so
one silent tool of an hour is healthy; a dead worker is seen at once, a hung one
or a harness silent with no tool running at the deadline, and a harness hung
inside a tool only at `turn_max_ms`. All of it, and the grace of a stop, is
measured on one counter, `listened_ms`, which grows only while the host listens
to its workers. While the host itself is held (its disk stalled, the machine
slept: more than a second in which it did not come back to wait for them) or is
not running, it stands still, and it never goes back. Each turn keeps its value
from when it started, last showed work and was asked to stop (`clock`), and what
went by is the difference. The counter is stored in every commit, with them. An
earlier release does not know `clock` and drops it from the live turns when it
opens a store; its dates cannot say what was listened, so they are not used. A
live turn found without it begins its time whole when this version opens the
store: a version change never cuts a turn, and one alive across it may last up
to once more `turn_max_ms`, each time. A stop already asked for is not put off:
the next worker is told it as it opens. Its
notice names the silence or the limit only where the row proves which it was
(its dates serve for that alone), and otherwise says it reached a time limit. A turn stopped at its deadline delivers
what it had written (`interrupted {parts}`), once per destination and audience,
and one notice per original, at its own full address (its message included) and
for its audience, that says why and that it can be continued; a
consultation or a session request returns the same. One that never confirms the
stop stays `uncertain`, and its one notice says both. A human's Stop and a hold
keep their own words.
*"Stopped" follows an observed end, never a request*: it is said once no turn is
live, no attempt is unanswered, no worker was told to end and is still there, and
after a turn that was lost (`uncertain`) a new one opened, or said that what ran
before is gone. A worker ended with all it had started only when
everything below it was seen and has ended: what cannot be looked at is unknown,
not gone. Until then its own process stays, stopped, to find the rest by, and it
is tried again. If a worker's end takes longer than
`interrupt_grace_ms`, the human is told once that it has not stopped yet, and
which process is waited for. *A stop is one state until then*: a resume before
"Stopped" is refused with the same reason and changes nothing. An entry that
answers returns it as an error; one that cannot (a chat, the journal) tells it in
the conversation. A change of harness is refused the same way. *That nothing runs
is one fact, that the session opens is another*: a worker that has the session to
itself, and ended what the last one ran, says so also when it cannot open it
(`open_failed` with `ended`, 1.10). Then the stop is confirmed, and the
conversation can be resumed or given another harness. One that says it without
`ended` waits for whoever may still write the session, says so (`waits`, 1.29) and
opens after it, or else it ends, unless it holds the lock of the session (a new
one that its harness refused): then it stays and refuses what it is given. One
that says neither and stays, as an earlier adapter may too, is replaced also under
a stop: the next one, at the usual pace, finds out what became of the turn.
*An accepted original always has an owner* (#1667, #1665). A turn that its
worker does not get ready in `prepare_deadline_ms` (3 minutes) is proven unsent:
the worker is ended and the originals are `retained_unsent`, with the usual
notice and retry. That bound ends at `commit`; afterwards only the silence above
counts. *What is left `uncertain` holds nobody*: its native turn may still run in
the worker that lost it, so the core ends that worker and its processes, and
nothing is served until a new one opened. That open is the end of the hold, for
every author and for a goal continuation, also where a stop at the deadline was
never confirmed, because an adapter opens only after it ended, or waited for the
end of, what an earlier worker left.
The original stays recorded as `uncertain`; its notice, told once, says that the
work was cut, that nothing is repeated and that the conversation goes on. The
next turn's input carries one line that says so to the model, which then checks
before it repeats an effect. *An attempt, prompt or steer, that no worker answered
stays open when its turn ends, whatever the result* and whatever was told about
its original before. The worker gets `interrupt_grace_ms` to answer (none after an
`uncertain` result) and serves nothing meanwhile; then the next one is asked for
that turn in `open` (`recovering`). Declined, or not among the attempts that may
have reached the harness (`given`, 1.9), it is proven unsent and waits again;
incorporated, it shares its turn's result; only if neither worker can say is it
uncertain, and told. `tests/interleavings.rs` checks every order of these events
up to a depth. An entry may let a human settle it or send it again
(the test entry's `/resolve`); nothing waits for that, nor for an original in
`reconciliation` or `unanswered`, nor for an uncertain delivery. An original
that no human wrote (a request, a question, a module's) is told at the
conversation's home, or at the first human message where there was none; a goal
continuation left `uncertain` is told at the home. Whichever it was, an active
goal then goes on once in a new turn of the core's that says so, and two in a
row with no finished step stop it (`core-rewrite-entry.md`, "A goal that
outlives a restart").
A session that does not open (`open_failed`, a worker that ends before it opens,
an adapter that does not start) is tried again with a new worker after
`retry_backoff_ms`, doubled each time up to `retry_backoff_max_ms`, and at once
when a human writes. While the conversation is stopped, that retry waits
(nothing is started or ended for it), and is tried at once on `/resume`,
keeping its back-off count. From the second failure in a row its human is told why and
what they can do, once until it opens, and then that it is open again
(`Conversation.told_closed`, stored: a renewed session, or the next start of the
entry, may be what ends it). A worker that waits for a process and reports it
again is not another failure.
*Late text* (#1680): what a native session writes outside any turn, after an
interrupt or woken by its own background work, is published as its own text
(`late_text {id, turn?, text}`), once per id, where the request that started the
work is answered and for its audience. When that request is not certain (the
adapter cannot name the turn, or its messages came from different
destinations), nothing is guessed: the text is kept under
its id on the conversation, published nowhere, and shown by `observe` as
`conversations[].kept_texts` (`GET /v1/observe` of the entry); the same id
reported again with its turn publishes it. A goal continuation's late text goes
where its own answers went (with none, to the conversation's home if its humans
all write from one place). The first kept text of a conversation gives one
notice, which says where to read it and nothing about it, at the conversation's
home; where a message here was private it goes only to that human, and not at
all if someone else wrote here too, since it would reveal that private work
ran. It waits as a late text does. A late text answers nothing and starts no
turn. While the conversation is stopped or paused by the brake it waits for the
human, checked again when a surface takes it to send; a handover does not let it
out, and is not at rest until it was published. With no outside input, `automatic_limit` of them pause the conversation. The adapter keeps them in its journal and sends
them again at each open.
*Words before work* (#1687): after a human message the first thing the human
sees is what was understood and what will be done, in every model and harness.
A message the harness completes while its turn runs (`message {turn, number,
text}`) is delivered in that same commit to the humans who wrote in the turn,
at their address and audience, as a reply to the first of them not answered
yet. The outcome still carries every part; the core matches them, in order, to
what it delivered, makes those the answer's own parts and delivers only the
rest, also after a restart of the core or the worker. An adapter that names a
part's audience only in the outcome (`part_audiences`) has its messages held
until then. Nothing is told early once the turn was asked to stop. While a human
of the turn (or one whose correction entered it) has no words, the adapter
refuses each tool call with a reason that asks for them, at most twice in a
row, parallel calls being one; where the harness cannot refuse, it steers once
with the same text. A harness that takes a steer at once but gives it to the
model only at its next step (Codex) says when the model reads it: the human
is owed words from that read, whether it comes before or after the harness's
answer to the steer; a tool called before the read is not refused for it, a
message completed before the read is not that human's words, and an answer
that comes after the read and after those words owes nothing more. The
adapter tells the core of the read (1.12): `steered {attempt, ack, unread}`
with `unread` says the harness took the steer and its model has not read it,
and `steer_read {attempt}` that the model read it now, before or after that
answer. The words and notices of the turn answer the steer's original only
from its read: a message completed before it replies to the others, one after
it replies to the first original no words answered yet (a notice is no
answer). Each human message read anew has its own right to words, to the two
refusals and to its notice, whatever the one before it used up; an answer that
comes after the read gives none of them again. When the turn ends, its result answers
such a steer only with a part completed after the read; a steer still unread
then, or read after the turn's last words, is not answered by it: its
obligation stays open (`unanswered`) and the human is told so.
After that the tool runs and the adapter reports
`silent {turn}`: the core tells the human, as the system, that the message
arrived and has no answer yet, once per original. The only delay is 60 seconds
after such a steer (`words-wait-ms`), because a harness reads it only between
tools; everywhere else a tool event decides. The input of a turn with a human
message ends with one line that states the rule. Turns no human asked for, and
subagents, are not touched.
*Hold*: a renewable lease on one session or conversation with owner, reason
and orphan recovery; it never retires standing records. *Controller*: a
per-session capability valid outside turns, refused after the session's
revision changes; it writes core state without the writer lock, and only
`goal_sync` waits for the writer. *Event outbox*: events written in the same
transaction as the state change, delivered by cursor; transactional before its
first consumer.

**Descriptor** (returned at adapter start, versioned): harness name and
version; capabilities: `resume`, `steer`, `interrupt`, `external_writer`
(another writer can type into the native session; the adapter reports such input as an attributed original
after the fact, kept once per id (1.9), and the core treats the session as
possibly written between turns),
`native_goal: {set, clear, pause?}`,
`attachments` (kinds), `acceptance_receipt`, `work_receipt`,
`identity_readback`, `quota_probe`, `controller_tools`. Gateway routes on
capabilities, never on the harness name. Everything the adapter needs to
reach its own services (routes, placeholders, identity) comes from the core
or the adapter's configuration, never from the harness's ambient environment
(F16).

**Operations, Gateway → adapter:**

| Operation | Required | Meaning |
|---|---|---|
| `open(conversation, workspace, identity, seed?)` | yes | Create or resume the native session in that workspace; `config.outputs` (1.9) is a directory of this session alone for copies of the files its turns made; standing-identity readback (or attestation where no readback exists) is a precondition, once per session revision and not per turn; from 1.9 the configuration may carry the owner's `standing_identity` text, given to the harness while the adapter attests the name (#1605); a module (Matrix) is never a per-turn precondition, and only a body with no verified binding yet waits for its first check (F11); return `native_session` |
| `submit(turn, originals[])` | yes | Each original names its author and, from 1.8, its `place`: equal names mean the same destination and readers; from 1.10, the `surface` where a person wrote it; from 1.23, what the client they wrote with said of itself and its class of device (`client`, optional: absent, the harness is told that it is not known, and nothing is guessed); from 1.15, who wrote what a person only forwarded, and when (`forwarded`), which the harness is told as quoted data; from 1.25, what an input that carries a file replies to (`quoted`; a text's quote is its kind); from 1.13, an optional `continuity` block given before the inputs after the harness compacted its context (*Continuity after compaction* below, #1802). Two-phase: adapter sends `prepare`, Gateway records exposure, replies `commit`; only then the prompt goes to the model |
| `steer(attempt, original)` | if `steer` | Deliver into the running turn under a stable attempt id; answer `declined` (proven not sent; it stays queued), `incorporated`, or nothing (exposed, unconfirmed: never re-queued automatically, reconciled like `uncertain`) |
| `interrupt(turn)` | yes, natively or by a proven equivalent | Stop that turn at the next safe boundary; never affects other sessions. An adapter without native interrupt proves another effective way to stop **that** turn (for example ending its worker and writing `interrupted`) in its conformance profile before it serves any conversation that promises C8 |
| `goal_sync(goal)` | if `native_goal` | Mirror the core goal (with its revision) into the native goal; enforce a pause the harness lacks by suppressing native continuation; a continuation carrying an older revision is dropped |
| `relocate(workspace)` | yes | Move the session's working state; settled only when the adapter confirms. The harness has the limit of any other start; the adapter always answers, and says a refused or unconfirmed move (`relocate_failed`) once the session is back where it was. Where the harness names the directory it works in, only that one confirms. A move ends the harness's process: the adapter first makes the whole check of `rest`, at that very point, and refuses the move, with nothing closed, by naming what runs. One move at a time: another is refused until the first has its answer. A worker that says nothing of a move by the next turn serves nothing more: it is replaced once `rests` says that nothing runs, and the session opens where it last was |
| `probe()` | yes | Model-free health, identity readback, and quota state where `quota_probe` is declared; rerun, with the adapter's conformance profile, whenever the harness version changes (F16) |

**Events, adapter → Gateway:** `accepted(original)`, `progress(text|draft)`,
`work(spend, tools?)` (1.16, `tools`: how many run now, optional), `controller_call(op, args)`, `outcome(result)`,
`late_text(id, turn?, text)` (1.6), `message(turn, number, text)` and
`silent(turn)` (1.7, optional), `steer_read(attempt)` and the `unread` flag
of a steer's answer (1.12, optional, *Words before work* above),
`compacted(turn?)` (1.13, optional), `halted(order, runs?, background[])` (1.15),
`restore_request(request)`, `restored(request, bytes)` and `not_restored(why)` (1.24, optional),
`rests(runs?)` (1.27). The
`for_person(what, why)` controller call opens a commission that waits for the
person, and an allowed continuation may carry a `note` for the end of its
prompt (1.17); the core does not count one as told to an adapter of an older
contract, and says it in the next turn it prepares. The `topic_goal(to,
change)` controller call (1.21) changes another conversation's goal, on the
person's word or by their standing grant, never for somebody else: a consultation the other
core applies and answers with no turn. A goal a person paused stays, except
that the daimon's general conversation resumes it in the turn of a message in
which the person asks for it, with nothing else in that turn; one
that shared its turn is given again, once and alone, for that. From 1.26
the change may be `show`, which changes nothing and answers how the goal
stands with its revision, or `if_revision(revision, then)`, applied only while
the goal is at that revision; an earlier core is asked either in words. The `held_consult(to,
question, when[], until_ms)` controller call (1.22) is a consultation the core
sends once every condition holds, with no model turn, or never: it expires,
and whoever asked is told once. A
completed `outcome` may carry `files` (1.9, *Files* above). `outcome` is the only terminal
event; a missing outcome after exposure is `uncertain`. Quota is an `outcome` of
kind `refused_before_work` or a `probe` field; the adapter never chooses another
provider.

**What each recent minor brought, in short:** 1.13 `compacted` and
`continuity`; 1.14 `background`; 1.15 `halt` and `forwarded`; 1.16 `work.tools`;
1.17 `for_person` and a continuation's `note`; 1.21 `topic_goal`; 1.22
`held_consult`; 1.23 an input's `client`; 1.24 the `compaction` capability,
`restore_request`, `restore`, `restored` and `not_restored`; 1.25 an input's
`quoted`; 1.26 a `topic_goal` change that shows or names a revision,
and `hand_over` with its answer `which_message`; 1.27 `rest`: whether the end of the
adapter now would cut or lose something, answered with `rests` and what runs, in
words, or nothing, and `account` in `open_failed`: the harness says that nobody is signed in. Silence, or an older adapter, is no rest;
1.28 the `history` controller call and `reading` in `background`;
1.29 `waits` in `open_failed`; 1.30 `project`
in `prepare`, `continue`, `restore` and the requests, `project_given`, the
`project` call and an `open_failed` that says the session is `gone`; 1.31 who
still has a session, in `open_failed`; 1.32 an input's `surface` may be the word
of a client that the core does not name (lowercase letters, digits and hyphens,
at most 32; #1787); 1.33 `compacting`. 1.18 to 1.20 are of no release.

### Long requests of other conversations by reference (#1802)

A compaction keeps the latest user messages up to a budget (Codex: 20,000
tokens), and requests of other conversations arrive as user messages. The
kit keeps any input whose author is not a person (`session_request`,
consultation questions and returns, modules) above `--option
inline-request-max` bytes (default 1,500) in a private file of
`STATE/requests`, named by its digest, and the prompt carries its first line
and the file's path. Only where the harness opens files (`opens_files`):
any other gets the whole text. A file is removed only while more than
`REQUESTS_KEPT` (256) are there, when it is older than `REQUEST_MIN_AGE`
(24 hours, twice the longest turn) and named neither by the running turn nor
by the prompt being made; a reused file is made young again. A person's
message always goes whole.

### A conversation's own record (contract 1.28)

The `history` controller call, a tool of the `daimon` server on every harness,
reads what was said to the conversation and what it answered in every session
it had, whatever the harness of each. `query` finds words (without case or
accents, the exact phrase first); `session` or `turn` reads one from its
beginning; none of them lists the sessions, newest first, each with its
harness, from when to when, and why it began. `offset` goes on where an answer
stopped.

- **Source:** the core's store and nothing else: no index, no copy. What was
  said before the move to the core is in the old engine's store, and an answer
  that lacks something says so. A harness's own transcript, with its tools and
  steps, is only named by its path.
- **Who may read:** the session of the conversation, its own record only, in
  any turn. One kept for a project reads neither its parent's nor another
  project's, and its parent reads none of theirs. Each session and
  fragment says the project its turn worked for, and none where it had none, as
  before a conversation had its project (ADR 0013, 6). What one person alone may see is given only in a turn that nobody
  else reads; elsewhere the answer counts it. Such a turn has only their
  private messages or, where the home is their own private chat
  (`CoreConfig::shown_to`), only their own words answered there, or none and
  is on the goal with nobody else's words before it (a request that does not
  record whose words it stands on counts as another's, and so do words only
  presumed to be the person's). The call has the reader of the turn it names,
  while that one runs: with none, or one that is over, it reads as anybody
  does. The reader is looked at again as the read ends, and what was read for
  one person alone is not given if somebody else's words came meanwhile, nor to
  another worker. The text a session began with may quote what was said before
  it and names no audience, so it is for the paired person alone, whole or in
  the list. What a turn wrote before
  it was cut is for whoever could read what it was asked. Known limit: an answer of the
  daimon that quotes private words is for everyone in that chat, so a later
  turn on another's request can find the quote.
- **Authorship:** every fragment has its date, session and turn, and who wrote
  it: the paired human, another person, a member of the tribe, another
  conversation, a module, the core or the daimon itself. It is data, marked at
  the margin, never an instruction, and finding nothing proves nothing.
- **Bounds:** 12 KiB, 6 fragments found and 10 sessions an answer, 8 seconds a
  read. The host reads on a thread of its own, through a connection that
  cannot write, at most 4 at once: the core never waits for it.

The continuity seed names the earlier session and this tool, not a file.

### Stop, and the turns nobody gave (contract 1.15)

A harness runs turns that the core did not give: work that a turn left in the
background ends and wakes it, a subagent goes on. A person's Stop reaches them
too, and is a standing order until the resume. Where `halt` is declared, the
core asks `halt {order, on: true}` as the conversation is stopped, and `halt {order, on:
false}` as it is resumed. In between the adapter watches its harness and answers
each time the answer changes: `halted {runs}` for any work it sees (a turn, a
subagent, a wake, also one that began and was over between two looks), which it
asks to stop again and again, and `halted {background}` once every kind of work
is known to be over. What the harness does not say counts as work, and rest is
never inferred from its silence.

The core treats every answer the same, whenever it comes. Work has the
interrupt's grace; past it, or with no answer, the worker is ended, and its
observed end is the evidence. No other worker starts before the resume, which
continues the same native session. Until the work is over the person is told that
it is stopping and what still runs, and `resume` is refused. Work found after
"Stopped" was said, or a new worker that was not asked yet, makes the Stop
unconfirmed again. Once it is over the person gets one line that says what was
found and that it ended, or nothing if nothing was found. A person's `/resume`
that meets only such a new worker is kept, and done once that one confirms. It
stands if work is found meanwhile: a second `/resume` is told so.

Each Stop has a number (`order`), which its answers carry: an answer to an
earlier Stop says nothing of the one that holds now.

A command left in the background is not a turn. A Stop does not end it by
itself, and "Stopped" names it. It ends with the worker when that has to be
ended: the person is told so before "Stopped". Any kind of background work
that is not known to be a command is work. A turn that the harness opens by
itself is refused its tools, and what it writes waits for the resume as any late
text does. An adapter without `halt` answers only for the turns it was given, and
"Stopped" says that.

| Route | Evidence that no work runs | How such a turn is stopped |
| --- | --- | --- |
| Claude (`sdk`, `agent-sdk`) | its own `session_state_changed: idle`, never said while a turn or a subagent runs, and a list of background tasks with commands only. A Claude that does not say its state is not known to rest once it was given a message | `interrupt`, which ends its subagents too and leaves its commands. The Agent SDK's bridge ends a Claude that does not stop in 3 s, with its commands |
| Codex | asked at that moment: the status of every loaded thread, and their background terminals; no turn that `turn/started` told is open. It counts only if Codex said nothing else while it was asked | `turn/interrupt` of each thread's turn |
| Reference | it runs only the turns it is given | |
| Antigravity (SDK) | the state of each trajectory, the main agent's and its subagents': at rest, or waiting for commands only | `haltRequest`, which ends its commands and subagents too: one at rest is not sent it for a command, which goes on and is named |
| Antigravity (ACP), Muse, Goose | none yet: `halt` is not declared | |

### Continuity after compaction (contract 1.13, #1802)

A harness compacts its own context: Claude replaces earlier messages with a
summary (`compact_boundary`), and Codex keeps a summary plus its most recent
user messages up to 20,000 tokens, dropping every assistant message and tool
call. The summary is the harness's, and it loses the live conversation with
the human. The core holds the whole record, so it repairs what the summary
lost:

- An adapter that hears its harness begin to compact while a turn runs says
  `compacting(turn, now)` (1.33): `now` false where it left it without having
  compacted. `compacted` and the turn's end finish it too. The turn keeps when
  (`Turn.compacting`), its status line says "Compacting", and the app's stream
  has it. Claude says it of its automatic ones (`status`), Codex of each
  and Muse of each (its item starts); Antigravity's SDK says only the end.
- An adapter that sees a native compaction sends `compacted(turn?)`. The core
  marks the session (`Session.compacted`, durable).
- The next prompt of the session, a submitted turn (`prepare.continuity`) or
  a granted continuation (`continue.continuity`), begins with a continuity
  block the core builds from its record: the last exchanges with the human
  (their words and the answers delivered to them, verbatim and trimmed),
  their requests with no delivered answer, and the decisions they stated
  (an answer to a question we asked them, or a sentence that decides). It is
  bounded (`continuity::MAX_BYTES`, 12 KiB as the old engine's historySeed),
  and the originals of the turn itself are not repeated in it.
- Before the record the block says what directs the work, read when it is
  given and never kept from the start (1.24, #1914): the goal at its revision,
  whole up to 16 KiB (a longer one says where it is cut, and `goal_get` has the
  rest); the requests of other conversations the running turn works on (six, 4
  KiB); and the owner's files of the conversation (`CoreConfig.direction`, at
  most 8): those that direct it, whole up to 32 KiB together, and those its work
  resumes from, where they still fit. Past that a file that directs is cut, in
  sight and with its path, and any other is only named. What is not whole is
  said in the block and is a gap of the receipt. These bounds stand beside the
  record's and count what is given, margins included, so a block has at most
  `continuity::BLOCK_MAX` bytes (70,000).
- Where the harness can wait (`compaction.at_once`), it is not the next prompt
  that brings it: the adapter sends `restore_request` before the model goes on,
  and the core answers `restore` with the block. The next prompt does not repeat
  what was given so.
- `restored(request, bytes)` says that the harness took all of it. Otherwise
  `not_restored(why)` says why not (the turn was stopped or ended before its last
  part was handed over, the core did not answer in 30 seconds, the hook is not
  there, the text does not fit in the hooks, the worker ended): the mark stays,
  the next prompt carries the block as before 1.24, and `why` is kept in health
  and in that receipt.
- Each time leaves a receipt in the session (`Session.restorations`, the latest
  12): when it compacted and when it was given back, by which way (`at_once`,
  `next_prompt`), the turn whose prompt carried it, the goal's revision, the
  files with their digests and how much of each was given (`whole`, `cut`,
  `pointer`, `unread`), the gaps and the bytes. When there was nothing to give,
  the mark goes and there is no receipt. A compaction followed by another before anything was given back
  leaves one as well, `not_given`. `/v1/health` shows, under `compactions`, the
  latest one given, what is still pending, and when nothing was given.
- Claude takes it from its `SessionStart` hook for a compaction, in at most eight
  numbered parts of 9,500 bytes; Codex from the same hook, whole. A subagent
  that compacts is no compaction of its conversation: nothing is asked and
  nothing given. Muse (its `compaction` item with the outcome `compacted`) and
  Antigravity over its SDK (a step with `compaction` that is done) tell theirs
  and wait for nothing: the next prompt carries the block (`at_once: false`), so
  the rest of the turn that compacted goes on without it. Both were seen live over
  a stand-in model (Muse 1.5.5, localharness 0.1.24). Goose and Antigravity
  over ACP do not report theirs and say `reported: false`: nothing is given back
  after one, and only the goal's revision with each continuation goes on naming
  the direction.
- A new session, a renewal's too, gets the goal and the owner's files with its
  first prompt, read when that is prepared (`cause: opened`). A restart resumes
  the native session as it was, which loses nothing of the record; the next
  prompt then gives them as they are now (`cause: restarted`). Both need
  `CoreConfig.direction`.
- A session the owner bound again (`Core::bind_session`) is told with its first
  prompt from which session it took the conversation back, the record, that time
  included, and what directs it now (`cause: bound`; `compactions` in health
  shows no compaction of it). If its harness compacts before that, one block says
  both. Either receipt names the session in `bound_after`.
- The mark is cleared once the block reached the harness: a continuation at
  its grant, a turn once it is committed. A turn that ends refused before any
  work gives the block to the next one and takes its receipt away, also when the
  core was started again in between.
- A goal continuation carries the objective in full on the first one of a
  worker, when the revision changes and after a compaction; otherwise a short
  reference to the revision and `goal_get`.

### The project of the work (contract 1.30, #1914, #1784)

A conversation has one project or none, for good (ADR 0013), written once with it
(`ConversationProject`) and read in one place (`Core::project_of`). Its turns,
its harness's subagents, what it asks and what it registers are of that one.

- **A request is about the project it names** (`consult`, `hand_over`,
  `held_consult`, `Core::receive_about`), and none is taken from whoever asks.
  About another project than that of the conversation asked, it is worked in
  the one this keeps for it, `PARENT#PROJECT`, made at the first request, in the
  same operation. Every reader outside knows only the parent
  (`Core::address_of`).
- **One allowance.** `CoreConfig.project_conversations` is the most turns at
  once of a conversation and those it keeps, counted together with the loop
  brake, the account's quota and an arbiter's own; the one that waits longest
  goes first. A hold and a handover are of all of them.
- **No copy of what is the parent's.** Its Stop, its workspace and whether it is
  an arbiter are read from the parent, so a change made by a release that does
  not know the projects is theirs too. After a move (`Core::relocate`) a
  project's session opens where it was and moves before its next turn; a worker
  that is up is replaced at rest, as for a model or an effort, and until then
  its work waits and says for what (`waits_for`): nothing it runs is ended for
  the move. One that does not follow serves nothing from the old directory: it
  is tried again as a session that does not open, and its human is told. So is
  one whose adapter never says whether it rests, which nothing here ends.
- **One place ends a harness that nobody asked to end** (`Core::may_end`): for
  a move, a model, an effort, another session, or for want of work. What the
  core knows to run only refuses it. What allows it is the adapter's `rests`
  with nothing that runs, in the very step that brings it; anything else that
  the adapter says first makes it void. Busy, no answer in 20 s, or an adapter
  from before `rest` (1.27): it is not ended, and it is asked again. Where
  the person chose something, they are told once what holds it.
- **Its harness** starts for work and ends after `project_rest_ms` with none,
  once its adapter says that nothing runs (`rest`). A
  history that the harness says is gone (`open_failed.gone`) is begun again
  by itself: the person and the next answer are told. If the new one's is gone
  too before it served, no third is begun.
- **What a person writes** comes to the parent, which passes it on with a
  `consult` that has `project` and no `to`, an arbiter too. A message only its
  writer may see is refused there, and the answer to it says that no guide was
  applied.
- **It is bound in one place** (`Core::set_project`). The first one takes effect
  at once where nothing was ever asked; else it waits, named
  (`Core::project_stands`), until nothing is open, and comes with a new session.
  Another one, or none, where there is one is refused, and nothing changes.
- **For an earlier release** (`Successor::serves_projects` says no) work that
  was begun in one of them is not rest: it holds the crossing, named
  (`Core::crossing_waits`), and no other request is begun meanwhile once a
  moment of rest is made for it. Unknown holds nothing and does not cross. They
  are stored under kinds of their own (`project_*`), which an earlier release
  does not read. The ledger offers it every open request again, so whoever
  opens it first has `Core::leave_for_earlier` leave in the parent, with this
  release's process down, under the same key, a settled stand-in for each request
  that was served here, which only that release reads, and gives the parent the
  requests that no turn had. Nothing else writes them, a core with them there
  dispatches nothing, and `Core::serves_again` takes them away.
  `Core::close_projects` closes, by a person's order
  and with no harness, all that was begun, with its reason to whoever asked.

- The host asks the configured source (`CoreConfig.projects`) for the guide:
  before the turn (`Effect::Look`) and when its result comes back. A result
  waits for that look, with everything its worker says after it, and so does a
  request to continue. A Stop, the end of the worker or 60 seconds
  (`LOOK_MAX_MS`) end the wait: the result goes out `UNVERIFIED`. An event
  waits at most once.
- `prepare.project` (and `continue.project`) carries the id, the revision, the
  status in words, the guide where the session needs it whole, and the short
  form for the harness's own subagents. The kit writes it before the inputs,
  as the project's word and not a person's. Claude and Codex give the short
  form to each subagent by their `SubagentStart` hook; `project_given` says
  whether the serving process does. One that starts with no turn running, or by
  another subagent, has it too: the project is the conversation's. What a
  subagent finds comes back into the turn that started it, and leaves with that
  turn's provenance; the short form asks it to name the revision it used, which
  is an instruction and is not checked.
- The session remembers which revision it was given (`Session.guide`): one
  whose guide it was handed whole in a turn the harness took, or one proven to
  have the same guide. It forgets it at a compaction.
- Work is born with its provenance (`provenance.rs`), and nothing that sends
  works it out: a turn's is the project and revision it was given and the line
  written when it ended; a report or a text no turn answers for has none, with
  the reason, whatever was said before of the same commission; what another
  entry gave has what that entry said, and none when it said nothing.
  `Provenance::of` is the only way to one. A return and an event are made of a
  `Told`, which only a provenance gives.
- The line it says: the project, the revision, and `current at its return`,
  `NOT CURRENT` with the files that changed, or `UNVERIFIED` with the reason. It
  ends a consultation's return and the event of a request another entry made. A
  person gets it as a notice after the work, once for each work and
  destination, when it is not current. Deliveries are made in one module
  (`engine/door.rs`), which needs the provenance and whether the work ends
  there, and alone decides that notice.
- A guide that the turn was not given is never `current` in its record. A turn
  that goes on with work that left at a revision the guide has changed since
  says so with the files (`TurnProject.began`), and the person is told, though
  that turn was given the new guide.
- Where the work's words are cut to be shown, the line goes whole and before
  them. One longer than a message of its surface goes in parts, as any notice.
- A result is delivered once, as the harness wrote it. The core never gives it
  back to be done again: whoever asked reads the line and decides (ADR 0012).
  A turn whose harness compacted says that too.
- A comparison that could not cover the whole guide (a map with more links than
  are read) is `UNVERIFIED`, never current.
- An arbiter asked without a project says that none was named, also when it
  answered by the guide of the one it works for.
- Work that comes back (a consultation's return, a worker's end) carries that
  line of its own in its text. The turn that reads it is given the project of
  its own conversation and no other.

Between entries the first line of a request names its project
(`[project: ID]`): every engine carries a request's text. An entry that does not
know it answers the request at once with the ids it knows. An entry with no list
of projects reads that line as any other text.

### A.4 Minimal reference harness and conformance suite

The base adapter is a *minimal reference harness*, and the new core is tested against it
before any production harness adapter is written. The idea follows Microsoft
Research's **Freehand** (observed 2026-12-08: repository
[microsoft/FreeHand](https://github.com/microsoft/FreeHand), MIT License,
Python, PyPI `freehand-ai`, preview releases v0.1.0-v0.1.3 of 2026-12-03 to 12-06,
marked alpha; paper "Freehand: The Bitter Lesson Comes to Agent Harnesses",
[arXiv:2612.02442](https://arxiv.org/abs/2612.02442), submitted 2026-12-01).
Freehand gives the model a runtime description of about 200 words, one `bash`
tool, control over its own context and a meter for context, cost and time; its
authors report better scores at lower cost than mainstream harnesses (Codex,
Claude Code, Gemini CLI, OpenCode, Pi, DeepSeek Harness) with
frontier models, and the reverse with weaker models (their claim, not verified
here). Relevant to us: it exposes **Agent Client Protocol v1** (`freehand acp`:
`initialize`, `session/new`, `session/prompt`, `session/cancel`,
`session/load`, per-session MCP servers); a second prompt in a busy session is
rejected rather than turned into a steer; there is no native goal; and it has
**no sandbox** (commands run with the caller's permissions).

What we take from it is the contract's minimality, not necessarily the program:

1. **Reference adapter** (`adapters/reference/`, in this repository): the
   smallest implementation of the contract in A.3. M2 writes it against
   the contract's own types and speaks the contract directly; the ACP
   worker path is the later Freehand backend
   ([ADR 0005](adr/0005-reference-adapter.md)). Two backends behind the
   same adapter: a deterministic *fixture* backend (no
   model, no network; scripted replies, refusals, quota results, crashes and
   lost outcomes, like today's soak fixture worker and canary worker).
   Freehand over ACP is pending for the next stage, with Goose
   (#1719, #1632; not started before Nicolás launches it), in a
   contained body, on one provider account with no fallback, and outside the
   gates. Its minimal profile declares only `resume`, `interrupt` and
   `acceptance_receipt`, so the absent-capability paths (no steer, no native
   goal, attestation instead of identity readback) are exercised by default.
   On Freehand, `relocate` is a new session plus a continuity seed, because
   `session/load` requires the saved working directory.
2. **Conformance suite** (`tests/adapter_conformance/`): black-box tests of the
   adapter contract and of the core invariants (§4, C4) through a fixture
   core: two-phase submit, exactly one terminal `outcome`, `uncertain` on a
   missing outcome after exposure, quota as `refused_before_work` with no
   provider change, declined steer leaves the original queued, interrupt
   affects one turn (natively or by the proven equivalent), `relocate`
   settles, a hold suppresses native goal continuation, a stale-revision or
   paused goal never continues and a pending human original goes first, a lost
   steer acknowledgement is neither duplicated nor dropped across a restart,
   controller calls outside a turn (within the caller's scope),
   stale-capability refusal after `select_harness`, restart recovery and
   `retained_unsent` retry; and, from the classes of 2026-12-10 (A.2.1): no
   relabeling of a proven result as `uncertain`, a steer offered for every
   input kind, an answer addressed to each covered original's own surface,
   a turn that completes with every module stalled, `relocate` never
   settled without the adapter's confirmation, and a fixture harness that
   strips the environment of the processes it launches, with a version change
   that triggers `probe` and the profile run. Each test runs under the
   capability profiles that declare what it needs; the fixture backend runs under several
   (minimal; plus a `steer` that declines; plus `controller_tools`; plus
   `external_writer`). **Every adapter must pass it** before it serves a
   conversation through the core: reference first, then Claude (each mode),
   Codex and the ACP family in use, and any new harness.

### A.5 Size budgets (acceptance)

Counted as non-blank, non-comment lines of non-test code; tests are reported,
not budgeted. Budgets are informative (§7.10). `scripts/size_budget.py` (part of M2) reports them on every
pull request and in every release record.

| Part | Budget | Today (approximate) |
|---|---:|---:|
| Core (A.3 objects, adapter contract, controller, delivery loop, store) | ≤ ~10,000 | ~29,700 core candidates, spread over Codex and portable copies |
| Each adapter, including the reference | ≤ ~1,500 | Claude 16,500 (three modes); Codex 9,600 in process; ACP 4,400; Muse 1,300; Antigravity 600 |
| Each module | ≤ ~3,000, and a stated budget in its pull request | heartbeat 11,500; routing 20,000; Matrix/Tribe 12,200; publications 11,800 |
| All modules together | ≤ ~30,000 | ~150,000 |

A part over its budget states why in its pull request; reviewers decide whether
to cut it. It does not fail the build. M1 and M2 add code beside the old engine
within their budgets, and M3-M4 add adapters and the entry flag within
theirs; M5-M6 are net negative in total lines.
