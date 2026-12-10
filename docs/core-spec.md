# Daimon fleet rewrite, starting with the Gateway core: a plan built on continuity

Status: **plan, not started.** Documentation only. Revised 2026-12-10 with
that day's failure classes (A.2.1) and a concrete parity gate per step
(§2.1). Work begins only when the
start condition (§0) holds; until then every milestone is "not started, gated
on the start condition".

## 0. Start condition

The rewrite is a plan ready to start, not work in progress. It starts when all
of these hold, checked and recorded by the maintainers:

- [ ] Every item of the 2026-12-08 agreements ledger is done and verified live.
- [ ] Every daimon runs on the shared Claude pool and answers normally.
- [ ] The alert-attention habit is live: incidents are picked up and resolved
      or repaired, and resolved alerts leave the human's view.
- [ ] No open P0 incident.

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
| C3 | **The native thread of thought continues** | The current native session resumes; when it cannot (harness change, incompatible store), the new session starts from a continuity seed and the old one is archived read-only, never deleted |
| C4 | **No human word is lost silently or answered twice** | Every received original keeps its receipts; an `uncertain` one reaches the human with a resolve action, never replayed automatically |
| C5 | **Work in flight is carried, not dropped** | At cutover a conversation is at rest, or its running turn finishes first; queued and retained originals move with it; goals keep objective, status and authorship |
| C6 | **Beings can still reach each other** | Who can address whom (Tribe, mailbox, A2A, session requests) is the same set, or wider only by an explicit human decision |
| C7 | **What was published stays reachable** | Home artifacts, publications and their links keep resolving |
| C8 | **The human keeps the brake** | At every moment the paired human can stop a conversation's work and see that it stopped |

**Functions already decided that must keep working now and survive the rewrite.**
Each is a function, not a mechanism: the current choice is named, and any part
may be replaced, or a better alternative adopted, when it serves the function
better, recorded as an ADR (§7).

| # | Function that survives | Current choice | Source |
|---|---|---|---|
| C9 | **One publication, every surface**: what a daimon publishes appears in its home and its shared places under one permission check | Daimon Home on the web and the Holodeck house, rendering the same surface | Refactor roadmap of 2026-11-29, "Done when" 1 and 5 (private operations record); [project contract](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/project-contract.md) |
| C10 | **Organizing principle, not a fixed stack**: every action is available as a CLI command and as an MCP tool with typed results; beings and conversations coordinate agent to agent; one UI description layer is shared by homes, Holodeck and apps | Rust core, A2A, A2UI | Default app stack, 2026-11-29; architecture review of 2026-12-06 (private operations record) |
| C11 | **Work keeps its order**: continuing work is versioned, its issues and state live with the project and stay recoverable without a forge, and each conversation knows which project and revision it is working on | Git repositories, the project's distributed work record | [Project contract](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/project-contract.md); [work standard](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/work-standard.md) clauses 2-4 |
| C12 | **Each conversation has its own place to work**, never shared with another and kept across a harness change | One permanent workspace folder per topic with its own checkout | [Work standard](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/work-standard.md) clauses 1-2 |

Everything not in these tables is a mechanism: owner-socket commands, client API
shapes, projected text formats, Telegram command names, heartbeat batching,
provider fallback, global Stop, static lists, per-harness entry paths, observer
cards, workflows. A mechanism stays only if it earns its place (§3).

## 2. How continuity is checked

Efficiency is reverence: the gates are the minimum that protects C1-C8, and a
check that protects no contract point is dropped.

1. **Export and verify, once per move.** `gateway continuity export` writes a
   conversation's C1-C8 state as one self-checking bundle (history with digest,
   originals with receipts, goals, native session refs, surface addresses,
   reachability, published links), read from a snapshot without writing.
   `gateway continuity verify` checks the bundle against the new engine after
   the move: nothing lost or duplicated, the session resumed (or seeded with a
   recorded reason), addresses and links resolving. The same bundle is the
   rollback: re-import into the other engine, with anything accepted after the
   flip. Old tables are not dual-written.
2. **One live exchange.** The human writes, the daimon answers in the same
   thread remembering the previous turns, and the human can stop it and see it
   stop (C8). This is the gate that matters.

**Proportionality.** If a detail is lost and recovering it is costly, it is not
recovered; one line in the move record names what was left behind. C4 is the
exception: a human original is never dropped silently.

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
   with its class (A.2, A.2.1).
2. **No regression.** The new engine must pass every journey that passes on the
   old engine. It must also pass every known failure whose class it claims to
   remove.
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
5. **Every class has a journey that exercises it.** Each failure class in A.2
   and A.2.1 is named by at least one journey below and has one core-level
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
   its job.

| Id | Journey | Protects | Classes | Implemented today by (all in CI) |
|---|---|---|---|---|
| J1 | Every original is kept and answered once, and its complete reply becomes visible | C4 | — | `scripts/parity_soak.py --smoke --strict` invariants (`lost_original`, `unsafe_replay`, `partial_marked_complete`, `no_visible_status_or_reply`, `reply_without_native_terminal`); `tests/ingress_io.py`, `tests/original_delivery_io.py`, `tests/late_originals_io.py` |
| J2 | Under each fault, J1 holds and the topic serves again | C4, C5 | F1 | Parity soak faults `worker_crash`, `gateway_restart`, `telegram_restart`, `acp_reconnect`, `quota_refusal`, `expired_permits`, `deploy_rollback` |
| J3 | A human message sent during a running turn reaches that turn, whatever its kind (text, reply quoting the turn, voice transcript, file) | C4 | F5, F13 | `tests/media_steer_io.py`, `tests/conversation_live_response_http_io.py`, `tests/ingress_io.py` |
| J4 | An answer reaches the original it was promised to, on that original's surface, after a handoff, a continuation or a late packet | C2, C4 | F14 | `tests/session_requests_io.py`, `tests/routed_native_returns_io.py`, `tests/workflow_native_returns_io.py`, `tests/handoff_direct_work_io.py`, `tests/late_originals_io.py` |
| J5 | Goals keep their objective, status and authorship, and the session controls its goal inside and outside a turn | C5 | F6 | `tests/goal_controls_io.py`, `goal_activation_io.py`, `goal_delegation_io.py`, `goal_recovery_io.py`, `goal_inspection_io.py`, `goal_objective_repair_io.py`, `warm_controller_io.py` |
| J6 | Attention returns (heartbeat, alerts, inbox, mailbox) are offered, settled and never left stuck | C4 | F1, F2, F10 | `tests/heartbeat_io.py` (plain, `--inbox`, `--mailbox`, `--terminal-recovery`), `tests/heartbeat_review_io.py` |
| J7 | The human stops one conversation and sees it stop, and the others go on | C8 | F4 | `tests/stopping_io.py` |
| J8 | The workspace stays the conversation's own through relocation and a harness change | C3, C12 | F8, F9 | `tests/workspace_settle_io.py`, `tests/session_workspace_http_io.py`, `tests/topic_projection_io.py --migration`, `tests/topic_harness_migration_io.py` |
| J9 | Beings reach each other, and a slow or silent Matrix host does not stop a turn | C6 | F7, F11 | `tests/matrix_conversation_http_io.py` (plain and `--funded`), `tests/matrix_publication_http_io.py`, `tests/foreground_signed_io.py`, `tests/tribu_io.py` |
| J10 | Each daimon stays itself in every body and harness | C1 | — | `tests/standing_identity_parity_io.py`, `tests/standing_identity_render_io.py`, `scripts/harness_identity_appendix.py static` |
| J11 | The same conversation and history appear on every surface and client, and published artifacts resolve | C2, C7 | — | `tests/conversation_http_io.py`, `tests/gateway_client_conformance_io.py --holodeck`, `tests/topic_projection_io.py`, `tests/artifacts_io.py`, `tests/artifact_return_io.py`, `tests/artifact_projection_io.py` |
| J12 | A quota limit refuses before work and never changes provider | C3 | F3 | `tests/provider_quota_io.py`; parity soak `quota_refusal` |
| J13 | Human replies keep priority over projections on a shared surface budget | C4, C8 | F15 | `tests/activity_io.py` (bot-wide cooldown, bounded automatic share, idle-card coalescing) |
| J14 | A record that never settles does not exhaust a shared budget | C4 | F12 | `tests/interaction_asr.py` |
| J15 | An adapter reaches its own services from what the contract gives it, also after a harness upgrade | C3 | F16 | Today, for Claude only: `adapters/claude/human-waiting-test.py`, `adapters/claude/seat-proxy-test.py`. From M2, the conformance case of A.4 (a fixture harness that strips the environment of the processes it launches), run for every adapter |

**Gate per step.** A step is not merged, and a milestone does not exit, until
its gate is green. Gates run in CI on the built executable, as the journeys do
today, except the per-conversation gates of M5, which are recorded runs.
Until M4, the journeys reach the new core through a **test entry**: an
isolated test executable that connects the same fake surfaces (Bot API, web
client, Matrix host) to the new core. It is part of M2's work and is never
wired into production.

| Step | Gate |
|---|---|
| **M0** | Baseline: J1-J15 run against the old engine at the M0 commit, and the result of each is recorded (*passes* or *known failure, class*). This is the parity reference, so nothing can fail here. |
| **M1** | J1-J4 and J7 are ported to engine-neutral assertions (rule 3) with the class cases of rule 5, and every journey still passes on the old engine. At the end of every journey run, `gateway continuity export` of its state verifies clean against the same engine (a round trip). The journeys' stores become the first export/verify fixtures. |
| **M2** | The conformance suite (A.4) passes on the reference adapter under every profile. The core property tests pass. One core-level regression exists per class F1-F16. J1, J2 (`worker_crash`, `gateway_restart`, `quota_refusal` and a new soak fault, `lost_outcome`, added in M2), J3, J4, J5 and J7 pass against the new core through the test entry with the fixture backend. |
| **M3** | Per adapter: the suite passes for its declared profile, and J10 and J15 pass for it. The parity soak passes on the new engine with that adapter's route (`claude-sdk`, `claude-console`, `acp-qwen`, `codex`, Goose canary): zero invariant violations, every fault held, and added first-text p95 no higher than the old engine's baseline plus the soak's 250 ms budget. |
| **M4** | Every journey that depends on the engine (all except J10's static check and J15) runs twice on the same build: once with the engine flag set to old, once set to new. A **flip journey** also passes. In it, a conversation with a queued original, an active goal and a retained return flips old → new → old, export/verify is clean both ways, and a human stop during the flip aborts it and leaves the conversation where it was (R2, R3). |
| **M5** | Per conversation: export/verify and the live exchange (§2). Per batch of moves (by body): the release in use has M4 green. In the seven days after each batch, an incident on a moved conversation pauses further batches; the maintainer classifies it against A.2 and A.2.1; if it is in a class the new engine claims to remove, or a new class, that batch's conversations roll back through R3 until a fix and its regression test land. |
| **M6** | Deleting old code keeps every remaining journey green against the new engine alone. A journey is removed only with a *drop* mechanism (rule 4). |

## 3. Evaluating the mechanisms

Before anything is moved, each mechanism gets one row in an inventory, measured
from the live stores and logs of every body (M0):

- **Used?** Calls, rows or events in the last 30 days, per body.
- **Which continuity item does it serve?** C1-C8, or none.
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

First reading, to be confirmed by M0 (inference, not measurement):

| Mechanism | Likely verdict | Why |
|---|---|---|
| Human original delivery and receipts | keep | It is C4 |
| Native session binding | rebuild | C3, but shaped around `codex_thread_id` (observed, A.1) |
| Goals | rebuild | C5; today split across several store files and Codex-specific paths |
| Heartbeat | rebuild small | Serves attention, not continuity; incidents F1, F2 |
| Provider fallback | drop | Breaks C3 (splits a conversation across providers, lost an image) |
| Global Stop by admission epoch | drop; per-conversation stop is C8 | Fenced every conversation for most of an hour and left the heartbeat dead for hours |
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
(#1440), global Stop disabled until it is bounded (#1454), static lists replaced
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
  obligation; one steer rule for every input kind; no module on a turn's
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
| **M2 Core, reference adapter, conformance suite** | Core (A.3) beside the old code, not wired into production; fixture backend; suite (A.4); the test entry for journeys (§2.1); engineering standard (§7) in CI | Reference passes the suite; M2 gate of §2.1 green; budgets (A.5) met; runbook R4 written |
| **M3 Adapters in use** | Claude (one adapter with modes), Codex behind the contract, the ACP family the inventory names | Each passes the suite, the M3 gate of §2.1 (parity soak on its route) and holds its budget |
| **M4 Engine flag** | Every entry point (Telegram, web, Matrix and mailbox, A2A, session requests, controller, heartbeat and alert producers, owner socket) resolves the owning engine from one per-conversation flag; per-conversation stop in the new engine | Every engine-dependent journey green with the flag on each engine and the flip journey green (§2.1); runbooks R2, R3 written |
| **M5 Move conversations** | Order: test, then review topics, then the maintaining daimon's own general, then the rest by body | Every conversation on the new engine, each with a clean verify and a live exchange; C9-C12 checked live |
| **M6 Delete** | Old engine deleted after seven days with no conversation on it; its tables one release later; *drop* mechanisms never ported | Code within budgets (A.5); no `Harness::` branch outside adapters |

Measures: conversations moved; verify discrepancies (target zero); lines
remaining (A.5); incidents per class.

### 5.1 Procedures (runbooks)

Each is written as `docs/runbooks/core-*.md` in its milestone and is the only
supported way to do the step.

- **R1 Export and verify** (M1). Snapshot read, export, verify against the
  owning engine, record the result and any proportional loss (§2) in one line.
- **R2 Move a conversation** (M4). Place a hold; wait for rest (no running turn,
  no submitting original, native goal continuation suppressed, no
  `external_writer` activity); export; import with the originals received
  meanwhile; verify; flip the flag; release the hold; live exchange. A human
  stop at any point aborts and leaves the conversation where it was.
- **R3 Roll back a conversation** (M4). Hold; export from the engine that owns it
  now, including what it accepted after the flip; import into the other engine;
  verify; flip back; release; live exchange.
- **R4 Adapter conformance** (M2). Build the adapter, declare its capability
  profile and contract version, run the suite for that profile, record the
  result; an adapter serves no conversation before it passes.

## 6. Risks to continuity this plan must handle

1. **Cross-body takeover.** Another body of the same being taking a
   conversation is a continuity event: the bundle carries the native archives
   (native stores are local to a body), and a fence across hosts enforces the
   one-writer rule before import.
2. **A human typing into a Claude console** is a second writer; the adapter
   reports it as an attributed original (capability `external_writer`).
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
   and modules; duplicated blocks of 50 tokens or more fail the build unless
   listed with a reason. No harness name appears outside its adapter (checked
   by grep in CI).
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
10. **Size budgets** (A.5) are acceptance, reported on every pull request.
11. **Review.** Every pull request to the core, the contract or an adapter gets
    an independent adversarial review before merge, recorded in the pull
    request with its findings and how each was resolved.

## 8. Decisions and checkpoints

- **Completeness of C1-C8** is reviewed by the designated reviewer at the plan's
  checkpoint; anything added there becomes part of the contract.
- **Mechanism verdicts** are decided by the maintainers against the §3
  criterion; only questions of what a daimon is, how beings relate, or whom
  something belongs to go to the paired human.
- **Order of moves:** test and review conversations first, then the
  maintaining daimon's own general conversation, then the rest by body.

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
| F14 | (a) An answer returned through a handoff continuation covered only the return and was classified internal, so the human never got the promised answer (DaimonApp #1517). (b) A late packet of web originals kept the topic as its origin with no message, and neither surface showed it; four answers stayed unsent between 2026-12-06 and 2026-12-08 (DaimonApp #1519) | Answer target recomputed per path | Each original carries its return address (surface, conversation, message) and its answer obligation from reception. A continuation or a handoff inherits the obligation. A result's target and visibility derive from the originals it covers, never from a turn-local declaration (A.3). Test: every covered original gets exactly one answer on its own surface. Journey J4 |
| F15 | The Activity observer kept 12 idle status cards on the same Telegram bot that carries the being's replies. Their text had a minute clock, so (inferred, no Bot API meter) each was edited about once a minute. A flood limit of about nine hours blocked the replies too (DaimonApp #1502: bot-wide cooldown, bounded automatic share, coalescing; the listener's side remains open in DaimonApp #103) | Shared surface budget without an owner | A transport owns one write budget per surface account. Human-visible replies come before module projections. A module's projection gets a bounded share and coalesces, and a rate-limit answer stops every writer of that account. Test: projections at saturation never delay a reply. Journey J13 |
| F16 | A harness upgrade stripped credential variables from the processes it launches for hooks. The loop guard's decider then ran without its seat-proxy placeholder and was refused (DaimonApp #1506) | Adapter depends on the harness's ambient environment | An adapter receives everything it needs (routes, placeholders, identity) explicitly from the core or its own configuration. A harness version change re-runs `probe` and the adapter's conformance profile before the adapter serves again (R4). Test: the fixture harness strips the environment of every process it launches, and a version change triggers `probe` and the profile run. Journey J15 |

Recurrences of earlier classes the same day: F9 is also F8 (per-harness side
state) and F2 (Codex as the implicit owner). F13(a) was also seen as a wrong
quote; #1513 kept the quote rule, because the quote was wrong only while the
newer messages were kept out of the turn. F11 and F12(a) are probably one
cause chain across two components; the Matrix half is daimon-matrix's own work
under §9.

### A.3 Core objects and adapter contract

**Objects.** *Conversation* (today: topic): one owner, its human
participant(s), a workspace and a selected harness, changed only by an
explicit attributed `select_harness`. *Session*: `{conversation, harness,
native_session, revision}`; one current per conversation; a harness change
opens a seeded new session and archives the old one read-only. *Original*:
immutable input with author, surface, text, attachments, its return address
(surface, conversation, message) and its three receipts (reception,
incorporation, publication). Its answer obligation is set at reception and
is inherited by any continuation or handoff that carries it; a result is
addressed and classified from the originals it covers (F14). *Queue*: per
conversation, human originals first; phases
`queued → submitting → accepted → answered`,
`retained_unsent` (retried by the core delivery loop) or `uncertain` (fences
that session, shown to the human with a resolve action). *Turn*: one adapter
execution; at most one per session. A human original that arrives while a turn
runs is offered through `steer` when declared, whatever its kind (text,
quoted reply, voice transcript, file); only the turn's own outcome closes it
to steering (F13). *Result*: `completed`,
`refused_before_work(reason, reset?)`, `interrupted` or `uncertain`, written
once; no later writer replaces a proven result with `uncertain` (F10). *Goal*:
a per-session record `{objective, status, budget?, accounting?,
native_goal_ref?, updated_by}` that its session or the human can change at any
time; the core stores and mirrors it and never schedules work for it.
*Hold*: a renewable lease on one session or conversation with owner, reason
and orphan recovery; it never retires standing records. *Controller*: a
per-session capability valid outside turns, refused after the session's
revision changes; it writes core state without the writer lock, and only
`goal_sync` waits for the writer. *Event outbox*: events written in the same
transaction as the state change, delivered by cursor; transactional before its
first consumer.

**Descriptor** (returned at adapter start, versioned): harness name and
version; capabilities: `resume`, `steer`, `interrupt`, `external_writer`
(another writer can type into the native session, as a human in the Claude
console's terminal; the adapter reports such input as an attributed original
after the fact, and the core treats the session as possibly written between
turns),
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
| `open(conversation, workspace, identity, seed?)` | yes | Create or resume the native session in that workspace; standing-identity readback (or attestation where no readback exists) is a precondition, once per session revision and not per turn; a module (Matrix) is never a per-turn precondition, and only a body with no verified binding yet waits for its first check (F11); return `native_session` |
| `submit(turn, originals[])` | yes | Two-phase: adapter sends `prepare`, Gateway records exposure, replies `commit`; only then the prompt goes to the model |
| `steer(original)` | if `steer` | Deliver into the running turn; answer `accepted` or `declined` (then it stays queued) |
| `interrupt(turn)` | if `interrupt` | Stop that turn at the next safe boundary; never affects other sessions |
| `goal_sync(goal)` | if `native_goal` | Mirror the core goal into the native goal; enforce a pause the harness lacks by suppressing native continuation |
| `relocate(workspace)` | yes | Move the session's working state; settled only when the adapter confirms |
| `probe()` | yes | Model-free health, identity readback, and quota state where `quota_probe` is declared; rerun, with the adapter's conformance profile, whenever the harness version changes (F16) |

**Events, adapter → Gateway:** `accepted(original)`, `progress(text|draft)`,
`controller_call(op, args)`, `outcome(result)`. `outcome` is the only terminal
event; a missing outcome after exposure is `uncertain`. Quota is an `outcome` of
kind `refused_before_work` or a `probe` field; the adapter never chooses another
provider.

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
   smallest implementation of the contract in A.3 over the existing ACP worker path. Two
   backends behind the same adapter: a deterministic *fixture* backend (no
   model, no network; scripted replies, refusals, quota results, crashes and
   lost outcomes, like today's soak fixture worker and canary worker).
   Freehand over ACP may be added later as a real backend, in a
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
   affects one turn, `relocate` settles, a hold suppresses native goal
   continuation, controller calls outside a turn,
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
not budgeted. `scripts/size_budget.py` (part of M2) reports them on every
pull request and in every release record.

| Part | Budget | Today (approximate) |
|---|---:|---:|
| Core (A.3 objects, adapter contract, controller, delivery loop, store) | ≤ ~10,000 | ~29,700 core candidates, spread over Codex and portable copies |
| Each adapter, including the reference | ≤ ~1,500 | Claude 16,500 (three modes); Codex 9,600 in process; ACP 4,400; Muse 1,300; Antigravity 600 |
| Each module | ≤ ~3,000, and a stated budget in its pull request | heartbeat 11,500; routing 20,000; Matrix/Tribe 12,200; publications 11,800 |
| All modules together | ≤ ~30,000 | ~150,000 |

A part over its budget is not accepted until it is cut, or its pull request
argues why the budget is wrong. M1 and M2 add code beside the old engine
within their budgets, and M3-M4 add adapters and the entry flag within
theirs; M5-M6 are net negative in total lines.
