# Core rewrite M2: core, reference adapter, conformance suite

> A record of its time. The suites of `tests/` and the runbooks that it names and that are no longer here went with the turns the Gateway ran itself: read them at `94cb9864a`.

Status: **M2 gate green after the M2 review (SabioAstra, 2026-12-11):
locally on the integrated branch (M1 round 2 and master merged); CI
recorded on PR #1533. Awaiting re-review.** Milestone M2 of [core-spec](core-spec.md) §5. Built on M1 (PR #1530)
and the M0 inventory (PR #1529). Nothing here is wired into production
([ADR 0001](adr/0001-core-beside-the-old-engine.md)).

## What M2 adds

| Part | Where | Notes |
|---|---|---|
| Core (A.3) | [`crates/daimon-core`](../crates/daimon-core) | Conversation, session, original (return address, audience, three receipts, one owner of the answer obligation), queue phases, attempts with stable ids and the three states for submit and steer, turn, result written once, Delivery per destination and part separate from Result, Consultation carrying a reference, per-session goal with the pre-continuation check, hold, controller valid outside turns, event outbox, SQLite store, host |
| Adapter contract v1.0 | [`contract.rs`](../crates/daimon-core/src/contract.rs), [JSON Schema](../crates/daimon-core/schema/adapter-contract.json) | [ADR 0002](adr/0002-adapter-contract-v1.md) |
| Reference adapter, fixture backend | [`adapters/reference`](../adapters/reference) | Nine profiles; [ADR 0005](adr/0005-reference-adapter.md) |
| Conformance suite (A.4) | [`tests/adapter_conformance`](../tests/adapter_conformance) | 26 cases; CLI for R4 |
| Test entry (§2.1) | [`crates/daimon-test-entry`](../crates/daimon-test-entry) | Fake Bot API, web client, fake Matrix host → new core |
| Parity journeys | [`tests/core_journeys`](../tests/core_journeys) | J1, J2, J3, J4, J5, J7, J16 |
| Engineering standard (§7) in CI | job `core` and `core-dependencies` in [ci.yml](../.github/workflows/ci.yml) | unconditional (rule 6) |
| Runbook R4 | [core-adapter-conformance.md](runbooks/core-adapter-conformance.md) | |
| ADRs | [docs/adr](adr/README.md) | 0001-0006 |

## The M2 gate (§2.1)

| Gate item | Result |
|---|---|
| The suite passes on the reference adapter under every profile | 27 cases; 176 case runs over 9 profiles: 176 passed, 0 failed (skips are cases whose capability the profile does not declare) |
| Core property tests | pass (`tests/properties.rs`: arbitrary interleavings of submit, steer, accept, outcome, crash, restart, stop, resume and lost outcome) |
| One core-level regression per class F1-F16 | 16 tests in `crates/daimon-core/tests/classes.rs`, one per class |
| J1 through the test entry | 3 cases pass (kept and answered once with the complete reply visible; lost acknowledgement of the last part with a restart; lost acknowledgement while running) |
| J2: `worker_crash`, `gateway_restart`, `quota_refusal`, `lost_outcome` (new) | 4 cases pass; J1's invariants hold after each and the topic serves again |
| J3 | 3 cases pass (plus: a late steer acknowledgement with no authorized part keeps its obligation open); (text, quoted reply, voice transcript, file and a web message reach the running turn; a lost steer acknowledgement is neither duplicated nor dropped across a restart) |
| J4 | 6 cases pass (a pending consultation does not block other originals; a private consultation with mixed audiences and a recipient with no part; consultation return after the initial turn closed, at the promised place; each surface and audience; an arbiter answers once; F14(b) late packet of web-only originals) |
| J5, J7 | 6 cases pass (a stop with a late Prepared commits nothing; "stopped" only on confirmation; goals inside and outside a turn with authorship; the combined J5/J7 sequence in the stop-hook form; stop one conversation, others go on, the pause survives a restart; a stop without native interrupt) |
| J16 | 5 cases pass (Telegram disabled, arbiter consultation, a correction while waiting, one answer at q1 that integrates both the arbiter and the correction; again with the arbiter's outcome lost with the Gateway process; the arbiter returning before the consulting turn ends, with and without steer; eight restart runs in parallel) |
| Sizes reported (A.5) | below |
| R4 written | [runbook](runbooks/core-adapter-conformance.md) |

The journeys ran three times in a row locally with no failure. Also in this
change: `cargo fmt`, clippy pedantic with `-D warnings` on the four new
crates, `scripts/core_boundaries.py` (0 findings), and `cargo deny` on the new
crates (advisories, bans, licences and sources ok; see the ignored advisories
below).

## Sizes (A.5, informative)

`scripts/size_budget.py`, non-blank, non-comment lines of non-test code:

| Part | Lines | Budget |
|---|---:|---:|
| Core (`crates/daimon-core`) | 4,817 | 10,000 |
| Adapter: reference | 1,054 | 1,500 |
| Modules | 0 (none yet) | 30,000 |
| Test entry (test-only, reported) | 793 | — |
| Core tests (reported) | 2,076 | — |
| Conformance suite (reported) | 1,605 | — |
| Core journeys (reported) | 403 | — |

## Old-store reads of the J1-J4 and J7 scripts (M1 → M2)

R1 left 124 old-store reads in the old journey scripts ("rewritten against the
M2 test entry or dropped with their mechanism"). The old scripts stay as they
are: they keep gating the old engine until M4 runs every journey on both
engines. Their outcomes are now asserted against the new core by the M2
journeys, through engine-neutral observations; the rest are mechanism reads
dropped with the M0 verdict of their mechanism (#1529, as revised by its
adversarial review at `805885f4`: G17 is now *rebuild* as one admission, and
only its duplicate per-harness paths are dropped).

| Script (reads) | What the reads observed | M2 assertion through the test entry, or verdict |
|---|---|---|
| `session_requests_io.py` (61) | session requests 11, direct parents 3 | Consultation (G20 rebuild): `consultation.from/to/original/state`, one owner, return at the promised place (J4 `consultation_return_after_turn_closed`, J16, conformance `consultation_one_owner_one_answer`) |
| | instructions 10 | routing instructions of the per-harness paths: **drop** with the duplicate paths; G17 rebuilds admission as one admission and one adapter contract (core test `f5_one_admission`) |
| | sessions 5, turns 4, results 4 | observation `conversations`, `turns[].result` (J1, J4) |
| | public deliveries 5, deliveries 5 | Delivery per destination and part (J1, J4 `each_surface_and_audience`) |
| | native messages 2, other 6 | native records: what the harness received (`Entry.received`) |
| `workflow_native_returns_io.py` (12) | workflows 5 | **drop** (G21: a workflow is a set of Consultations) |
| | native collections 4, turns 2 | native records; observation turns |
| `routed_native_returns_io.py` (9) | human interactions 4, deliveries 3 | original outcomes and deliveries (J4) |
| | workflows 2 | **drop** (G21) |
| `handoff_direct_work_io.py` (6) | publications, session requests | deliveries; Consultation (J4) |
| | instructions, handoff clarifications and acknowledgements | **drop**: duplicate routing paths (G17, rebuilt as one admission) and clarifications (G24) |
| `late_originals_io.py` (8) | fixture seeding of the activation time 1 | **drop**: seeds a mechanism's clock, not an outcome |
| | diagnostics 6 | outcome asserted by J4 `late_packet_of_web_originals` (F14(b)) |
| `original_delivery_io.py` (7) | instruction lookup 1 | **drop** with the duplicate routing paths (G17) |
| | diagnostics and the human-message count 6 | J1 `kept_and_answered_once` (messages the human saw, answers per original) |
| `ingress_io.py` (6) | sessions and turns (steer binding) | J3: attempt `via: steer`, `state: incorporated`, the running turn covers the original |
| `stopping_io.py` (6) | fixture seeding of retained global Stop operations | **drop** with global Stop (G9, F4); J7 asserts per-conversation stop |
| `conversation_live_response_http_io.py` (8) | native messages 3, sessions 2, inputs 2, deliveries 1 | J3 web steer: the web original reaches the running turn and is answered on the web |
| `CanonicalRouting.instructions` (1) | routing fixture | **drop** with the duplicate routing paths (G17) |

## Gaps and limits

- CI ran every job green at `4a2fd776`, including the unchanged old-engine
  journeys; the gate above was also run locally three times.
- The suite drives adapters through the fixture directive vocabulary. Real
  harness adapters (M3) need fixture harnesses that implement it.
- The reference adapter speaks the contract directly; an ACP backend
  (Freehand) is deferred (ADR 0005).
- The stop-hook form of J5/J7 runs on the reference adapter's `stop-hook`
  profile, which models a stop hook asking the core to continue. The real
  console hook is M3.
- `pending_human_original_goes_first` in the suite checks turn order; the
  refusal itself is proven by the core test (R4, Known limits).
- J6, J8-J15 do not run against the new core yet; they are M3/M4 per §2.1.
- The four advisories of rusqlite 0.37 and serde_json 1.0.149 are fixed: master's
  #1534 upgrade is merged into this branch and the new crates use rusqlite 0.44
  and serde_json 1.0.157; `deny.toml` ignores nothing.
- The store keeps every document in memory (ADR 0003); measured fine for the
  journeys, not yet for a body's full history. A body-scale measurement is
  due before the core serves real traffic (M4/M5), as the review recommends.

## M2 review (SabioAstra, 2026-12-11) and how each point was resolved

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | A failed SQLite commit left the operation's effects queued for the host | `Core::run` takes one recovery for a failed operation and a failed commit: effects, events, dirty documents and worker links roll back and the state reloads. The host no longer stops on a core error from a worker event: it ends that worker and tells the core once it can commit again. `Store::fail_next_commits` injects write failures | core test `commit_failure_sends_nothing_and_recovers_once` (failure injected when `Prepared` is recorded: no `Commit`, the store keeps `pending`, one recovery, one exposure, one answer) |
| 2 | A pause during `Preparing` and "Stopped" before confirmation | Durable stop at the request; `stopping` while the interrupt is requested; `stopped` (and the "Stopped" notice) only when no turn can still run: an outcome acknowledged it, the turn was withdrawn before commit, or the worker was seen to end. A `Prepared` after a stop, hold or interrupt request commits nothing and the turn is withdrawn. Native interrupt also reaches a preparing turn; the grace that ends the worker applies to it | core tests `stop_with_late_prepared_commits_nothing`, `stop_is_stopped_only_on_confirmation`; J7 `stop with a late Prepared commits nothing`, `stopped only on confirmation` |
| 3 | An obligation "answered" with no deliverable part; a consultation return lost part audiences | An original with no authorized part is `unanswered`: obligation open, notice with a resolve action. A return carries only the consulted parts authorized for the consulted original's audience and says how many were withheld; the consultation keeps the whole result | core tests `no_authorized_part_keeps_the_obligation_open`, `consultation_return_keeps_part_audiences`; J4 `private consultation with mixed audiences; a recipient with no part` |
| 4 | Identity not checked at open; receipts not tied to session, turn and attempt | `Opened` accepted only when asked and only as the requested identity (else `identity_mismatch`, originals queued); a descriptor for another harness is fenced (`harness_mismatch`); receipts, progress, work and recovered evidence change state only for attempts of turns of the sending session | core tests `identity_and_harness_are_checked_at_open`, `dissociated_receipts_change_nothing`; suite case `identity_mismatch_leaves_originals_queued` |
| 5 | An open consultation blocked unrelated human originals | Only the consulted obligation waits ([ADR 0007](adr/0007-only-the-consulted-obligation-waits.md), superseding ADR 0004's rule) | core test `consultation_has_one_owner`; J4 `a pending consultation does not block other originals`; J16; suite `consultation_one_owner_one_answer` |
| Improvements | Deterministic backend for M2; body-scale measurement before real traffic; A.4 aligned with ADR 0005; dependency exceptions tied to their fix; base | Kept; recorded above as due before M4/M5; A.4 now says the reference adapter speaks the contract directly and ACP is the later Freehand backend; exceptions removed after #1534; M1 round 2 (`6245ad77`) and master merged, results recorded on the integrated commit | this record; `docs/core-spec.md` A.4; `deny.toml` |

Contract note: the reference adapter now takes `--harness NAME` from its
launcher and declares it; a production adapter must declare the harness name
its conversation selected (M3).

## M2 review round 2 (SabioAstra) and the J16 race found by M4

| # | Point | Resolution | Evidence |
|---|---|---|---|
| M4 | J16's restart case answered the first question twice under parallel load | Race: the consulted side's return could be queued before the consulting turn ended (an arbiter faster than the owner, or both outcomes recovered after a restart in that order); the consulting turn then saw the consultation no longer open and its interim text answered the original, and the return's turn answered it again. The consulting turn now leaves the original waiting whatever the consultation's state; only a turn covering the return answers it | core test `return_before_the_consulting_turn_ends_answers_once` (fails without the fix); J16 "arbiter returns before the consulting turn ends (no steer)" (answered twice without the fix); J16 parallel-load case; 30 J16 runs under 8 busy CPUs with no failure |
| 1 | Stop confirmed before the worker ended | The core no longer records the worker gone when it asks for `End`: the turn stays live and the conversation `stopping` until the host reports the observed end (`on_adapter_exit` after kill and reap) or, after a restart, a new worker opens; `End` is asked once | core test `stop_confirmed_only_after_the_worker_end_is_observed` (both paths, `End` withheld, store reopened while pending; "Stopped" once); J7 without native interrupt checks "Stopping" before a single "Stopped" |
| 2 | A late steer acknowledgement could close an obligation with no visible answer | `answer_late` takes the same audience decision as a normal finish: no authorized part → `unanswered`, obligation open, zero Answer deliveries, incorporation recorded | core test `late_steer_ack_without_an_authorized_part_stays_open` (fails without the fix); J3 `late steer acknowledgement with no authorized part` |
| 3 | J16 did not check that the answer at q1 integrates the correction | The return carries the human's messages received while the question was consulted, as context; J16 requires `60/40` and the arbiter's answer in the single answer at q1, also after the restart | J16 (all five cases) |

## M2 review round 3 (SabioAstra)

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | A public return could carry a private message received during the wait | A return carries only corrections of the consulted question (same author, same place, an audience that may see its answer). The harness answers a turn as a whole, so a turn now covers originals of one audience only, and only originals of its audience are steered into it | core tests `return_carries_corrections_but_no_private_message` (fails without the fix) and F14; J16 sends a public correction and an unrelated private aside during the wait: the answer at q1 holds the correction and the arbiter, the aside is in neither the return nor any public delivery (failed before) |
| 2 | A started goal continuation recovered without outcome was recorded as withdrawn | Withdrawn needs positive evidence: the turn had attempts and all are proven not sent; otherwise uncertain (or interrupted when a stop asked for it) | core test `recovered_continuation_without_outcome_is_uncertain` (fails without the fix) |
| 3 | The host could report a worker's end without observing it | `end` reports only an observed end of that instance (reaped); a failed reap keeps the child and retries, and the core is told once, when observed; a worker not found was already reported by its exit | `tests/adapter_conformance/tests/host_end.rs`: reaping fails, the conversation stays `stopping`; once observed, one "Stopped" |
| M3 | J16 restart timing (6f20af95 on feat/m3-adapters) | Adopted: the restart case waits for the correction (and the aside) to be answered before restarting | J16 |

## M2 review round 4 (SabioAstra)

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | Three host paths (closed worker output, failed write to the worker, a core error on its behalf) could tell the core a worker ended without observing it | Every path that loses a worker goes through one place (`worker_down`): the core is told, and a replacement started, only once that instance is reaped; a failed reap keeps the child and retries; if the store fails after the end was observed, only the notification is retried | `host_end.rs`: a worker whose output closes during a pending stop stays `stopping` with no "Stopped" and no replacement while reaping fails, then one "Stopped" (fails without the fix); a commit failure right after the observed end retries only the notification and says "Stopped" once |
