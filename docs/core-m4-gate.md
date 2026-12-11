# Core rewrite M4: the engine flag

Status: **M4 gate green locally on `feat/m4-engine-flag`, 2026-12-11, including the flip of a real old-engine conversation; awaiting CI and the adversarial review (§7.11).** Milestone M4 of
[core-spec](core-spec.md) §5, with R2/R3 (§5.1) as amended by review B1.
Built on M2 (PR #1533). Production is unchanged: without an `[engine_flag]`
section the old engine opens no flag store and owns every conversation, and
no real conversation can move before the §0 conditions and M5.

## What M4 adds

| Part | Where | Notes |
|---|---|---|
| Engine flag | [`crates/daimon-engine-flag`](../crates/daimon-engine-flag) | Per-conversation owner and revision (default: the old engine, revision 0), the durable ingress journal, the R2/R3 handover with its conditional write, the `daimon-engine-flag` command; [ADR 0008](adr/0008-engine-flag-and-handover-journal.md) |
| Old engine routing | [`src/engine_flag.rs`](../src/engine_flag.rs) and the entry points below | The only new crate the old engine uses (`scripts/core_boundaries.py`) |
| Core side of a handover | [`crates/daimon-core/src/engine/handover.rs`](../crates/daimon-core/src/engine/handover.rs) | Hold, rest, external-writer evidence (contract 1.1), export/import/verify, activate/retire, consultation returns across engines, `id_space` |
| Test entry with the flag | [`crates/daimon-test-entry/src/flag.rs`](../crates/daimon-test-entry/src/flag.rs) | Runs as either engine beside another entry on one flag store |
| Flip journeys | [`tests/core_journeys/j_flip.py`](../tests/core_journeys/j_flip.py) | Flip old → new → old, stop during the flip, J16 with a flip at the correction |
| Translation between the engines | [`crates/daimon-continuity-bridge`](../crates/daimon-continuity-bridge), `continuity import` in [`src/continuity.rs`](../src/continuity.rs) | M1's bundle is the interchange: old bundle → new-core bundle (originals with text, surface, return address, dedup key and outcome; the goal; the old native session archived and a seeded new session, C3); new-core bundle → the old engine's earlier bundle completed with what the new engine accepted and answered (its answers become turns of the history, C2), imported into the live old store and read back exactly |
| Flip with the real old engine | [`tests/core_journeys/j_flip_old.py`](../tests/core_journeys/j_flip_old.py) | The release build of the old engine and the new core, both directions |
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
| Owner-socket commands naming only a thread | `topics interrupt-turn THREAD LOCAL`: a stop, so it goes to the flag first (aborting a handover that has not flipped), then to the owner; journaled for the new engine when it owns the conversation | n/a |
| A stop order typed inside a message | Detected before admission (`stop_phrase::is_stop_order`) and treated as `/stop`: flag first, then the owner | Applied as the conversation's stop when the old engine journals it |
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
| Flip of a **real old-engine** conversation | Passes 3 runs in a row with the old engine's release build: a Telegram conversation served by the old engine (its fixture Bot API and native app server) moves to the new core and back. R2: `continuity export` → bridge to-core → import → verify clean and equal to the expected result built from the originals the test sent; a human message and a late return exactly at the flip; the old process killed just before the flip and the new one just after it. R3: hold and writer evidence on the new core → export → bridge to-old → `continuity import` into the live old store, every carried row read back exactly → every original the test sent `settled` in the old engine's bundle; a human message at the flip back; the new process killed before the flip and the old one after it. Outcome: every original answered by exactly one engine (the old engine's history has one completed turn per message, the new engine's answers carried into it), the old engine never answered after the move, the new engine never ran what the old engine served, two flips and no abort |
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

## What the translation carries

| Item (contract) | Old → new core | New core → old |
|---|---|---|
| Telegram originals (C4) | Original: text, return address, dedup key, outcome | Status of the existing row, or a new row; still queued: journaled for the old engine (carry key) |
| Web originals of the entry conversation (C4) | Original on the web surface, dedup `web:ID` | `conversation_inputs` phase or a new row; still queued: journaled for the old engine's web entry |
| Voice and attributed transcripts (C4) | `voice_transcript` with the attributed transcript as text (Telegram: `interaction_voice_inputs`; web: the input's voice) | Carried back with the original |
| Attachments (C4) | Core attachments (digest, size, type); the bytes M1 carries are written to the incoming engine's file store | The old rows keep their references |
| Session-request instructions (C5) | Original `instruction:ID` | Stays retained in the old store. One the new engine took stays journaled, so it never runs twice |
| Retained returns (C4) | Original from the returns table | `engine_flag_returns`: `retained` or `submitted` |
| Consultations (C5) | Consultation, open or returned | `answered_at` once returned |
| Deliveries in flight (C4) | Per destination and part: published stays published, possibly sent stays **uncertain**, proven unsent is pending | A part the new engine published is `sent` with its message; an uncertain one stays as it was |
| Goal (C5), native session (C3), history (C2) | Goal; old session archived, seeded new session | Goal; the new engine's answers become turns |

**Late external returns on the way back.** A return that arrives for the conversation while the old engine does not own it is journaled. Once the old engine owns the conversation again, it lands as the old engine's own retained return in `engine_flag_returns`, keyed by its dedup. It is handed to a turn once and recorded as `submitted` before it is handed, so it is never handed twice. `j_flip_old.py` sends such a return at the flip back and checks that it lands once and that a turn serves it. A return the new engine served on the way there comes back as `submitted`.

## Gaps and limits

- **Mapping checked against synthetic rows.** The translation of web originals, voice, files, instructions, consultations and deliveries is checked against synthetic rows (`crates/daimon-continuity-bridge/tests/bridge.rs`). The real-engine journey exercises Telegram originals, retained returns and history. Rows of these kinds from a live store should be checked in M5's per-conversation verify.
- **Cross-engine consultations.** A consultation whose other side stays on the old engine is carried with its state. The return path across engines is the journal (proven core to core).
- **External-writer evidence.** It comes from contract 1.1 (`ProbeResult.writer_yielded`); the Claude console adapter must report it (M3).
- **No production host of the new core** exists yet. The flag store is a file on one body, and a cross-body fence (§6.1) is M5 work.
