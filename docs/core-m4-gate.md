# Core rewrite M4: the engine flag

Status: **M4 gate green locally on `feat/m4-engine-flag`, 2026-12-11; awaiting
CI and the adversarial review (§7.11).** Milestone M4 of
[core-spec](core-spec.md) §5, with R2/R3 (§5.1) as amended by review B1.
Built on M2 (PR #1533). Production is unchanged: without an `[engine_flag]`
section the old engine opens no flag store and owns every conversation, and
no real conversation can move before the §0 conditions and M5.

## What M4 adds

| Part | Where | Notes |
|---|---|---|
| Engine flag | [`crates/daimon-engine-flag`](../crates/daimon-engine-flag) | Per-conversation owner and revision (default: the old engine, revision 0), the durable ingress journal, the R2/R3 handover with its conditional write, the `daimon-engine-flag` command; [ADR 0007](adr/0007-engine-flag-and-handover-journal.md) |
| Old engine routing | [`src/engine_flag.rs`](../src/engine_flag.rs) and the entry points below | The only new crate the old engine uses (`scripts/core_boundaries.py`) |
| Core side of a handover | [`crates/daimon-core/src/engine/handover.rs`](../crates/daimon-core/src/engine/handover.rs) | Hold, rest, external-writer evidence (contract 1.1), export/import/verify, activate/retire, consultation returns across engines, `id_space` |
| Test entry with the flag | [`crates/daimon-test-entry/src/flag.rs`](../crates/daimon-test-entry/src/flag.rs) | Runs as either engine beside another entry on one flag store |
| Flip journeys | [`tests/core_journeys/j_flip.py`](../tests/core_journeys/j_flip.py) | Flip old → new → old, stop during the flip, J16 with a flip at the correction |
| Runbooks | [R2](runbooks/core-move-conversation.md), [R3](runbooks/core-rollback-conversation.md) | |

## Every entry point resolves the owner from the flag

| Entry point | Old engine | Test entry (new core) |
|---|---|---|
| Telegram, and TeleDaimon's admission over the owner socket | `telegram_ingress::run_journaled_update`: every update, also one held for a topic's creation or a rollout window; `/stop` and `/interrupt` go to the flag first | Telegram poller; `/stop` to the flag first |
| Web client and Gateway client API | `conversation_inputs` `input submit` (the entry conversation) | `POST /v1/conversations/ID/messages`, `/control` |
| Matrix, mailbox and heartbeat returns | `workflows::deliver` (the single delivery point of returns; Matrix inbox and mailbox are read into it) | `POST /v1/conversations/ID/returns` |
| Session requests and controller dispatches | `routing::dispatch` (every routed instruction) | same returns route; consultation returns between engines |
| Controller calls | `controller::command`: refused unless this engine owns the conversation | `POST /v1/controller`: same |
| Alert producers | `general::deliver_alert` (kept pending, retried) | n/a |
| Owner-socket commands naming `CHAT THREAD` | `stopping::command`: refused unless owned | n/a |
| A2A | No ingress in the old engine (the coordination graph is a read-only projection); nothing to route | n/a |
| Per-conversation stop in the new engine | | `Core::stop` of the owner after the flag's stop (C8) |

Items journaled by the old engine that its own store retains (instructions,
returns, alerts) stay retained and are retried; the retry is accepted only
once the old engine owns the conversation again and took the journal item
itself, so an item the other engine served never runs twice. Telegram
updates and web submissions journaled during an aborted handover are taken
back and run by the old engine's journal loop.

## The M4 gate (§2.1)

| Gate item | Result |
|---|---|
| Engine-dependent journeys with the flag on the **new** engine | J1, J2, J3, J4, J5, J7 and J16 (19 cases) pass with `CORE_JOURNEY_ENGINE=new`: every entry point of the test entry resolves the owner from the flag |
| Engine-dependent journeys with the flag on the **old** engine | On a release build of this branch, each of these old-engine journeys ran twice: unchanged, and through [`scripts/engine_flag_old.sh`](../scripts/engine_flag_old.sh), which is the same binary with `[engine_flag]` configured. No conversation has an owner record, so the flag names the old engine for every conversation. Results were identical both ways: `stopping_io` (J7, 4 cases), `ingress_io` (J1, J3), `original_delivery_io` (J1, 10), `media_steer_io` (J3, 3), `late_originals_io` (J1, J4, 4), `routed_native_returns_io` (J4, 3) and `provider_quota_io` (J12, 5). CI runs this set flagged as well. The other old-engine journeys run unflagged in CI. Live check: during a handover begun for the journey's topic, the old engine journaled the human update (`tg:1`, entry `telegram`) and accepted nothing |
| Flip journey | Passes 3 runs in a row: a conversation with a queued original, an active goal and a retained return flips old → new → old; verify clean both ways; a human message and a late return injected exactly at the owner change, each time; the outgoing process killed just before the flip and the incoming one just after it, on the way there and back. Outcome: every original kept and answered once, each executed at most once in the shared native store, never a live turn on both engines (sampled every 30 ms), two flips and no abort in the flag history |
| Stop during the flip | A human `/stop` during the handover aborts it; owner unchanged (old, revision 0); the conversation stops where it was, its hold is released, the imported copy stays dormant; after `/resume` the message sent during the handover is answered once by the old engine |
| J16 with a flip at the correction | The correction arrives exactly at the owner change while the arbiter (on the outgoing engine) works; the arbiter's return travels through the journal; one answer covers both originals at the promised place; the arbiter answered once |
| R2, R3 written | [R2](runbooks/core-move-conversation.md), [R3](runbooks/core-rollback-conversation.md) |
| Flag tests | 13 cases (every step's stop, a crash on each side of the flip, the way back, stale drivers, expired leases, own retries) and a property test over arbitrary interleavings of ingress on both engines, claims, steps in both directions, stops, lease expiry and driver crashes: one owner changed only by a flip, items taken only by the owner outside a handover, each taken at most once, none lost |
| Core and conformance | 16 class regressions, 11 invariants, the property test, 5 handover tests; the suite passes on the reference adapter under every profile |

Also: `cargo fmt`, clippy (pedantic on the new crates, `-D warnings` on the
old engine), `scripts/core_boundaries.py` 0 findings.

## Sizes (A.5, informative)

| Part | Lines | Budget |
|---|---:|---:|
| Core (`crates/daimon-core`) | 5,144 | 10,000 |
| Engine flag (`crates/daimon-engine-flag`) | 1,113 | 1,500 |
| Adapter: reference | 1,004 | 1,500 |
| Old engine: `src/engine_flag.rs` and the entry-point hooks | about 300 | — |

## Gaps and limits

- **Translation between the old engine's store and the new core.** The flip
  journeys move conversations between two engines of the new core (the
  entries run as "old" and "new" around one flag store). The old engine
  routes and journals for real, but importing an M1 bundle into the new core
  (R2 from the old engine) and the new core's documents into the old
  engine's tables (R3 to it) are not written. Until they are, no real
  conversation can be moved; §0 blocks that anyway.
- **External-writer evidence** comes from contract 1.1
  (`ProbeResult.writer_yielded`); the reference adapter reports it for its
  `external-writer` profile. The Claude console adapter must report it (M3);
  until then its conversations stay where they are.
- **Old-engine entry points**: a typed stop phrase inside a message is
  journaled as a human message for the owner; owner-socket commands that
  name only a thread (`topics interrupt-turn`) or act on the entry
  (`heartbeat`, `input` recoveries) are not individually routed (their
  effects reach a conversation through the routed paths above).
- **No production host of the new core** exists yet; the test entry is the
  new engine in the journeys. The engine flag store is a file both engines
  open on the same body; a cross-body fence (§6.1) is M5 work.
