# Core rewrite M4: the engine flag

Status: **all M4 gate items are green locally; awaiting CI and the adversarial review of this round.** The real old-engine flips (Telegram, DaimonApp) pass, and every engine-dependent journey runs with the flag on each engine (matrix below). M3's routes are verified on the new engine with their fixture harnesses.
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

## Adversarial review r1 (SabioAstra), how each point is resolved

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | R3 could overwrite another conversation's history: turn ids chosen by the bridge in a global id space, rows replaced without an ownership check, files written after the rows | The bridge no longer picks ids. A turn the new engine added carries `core:<original>`, and `continuity import` assigns this store's id in the same transaction, recorded in `continuity_import_ids`, so a retry reuses it. Before writing, every carried row whose key already exists must belong to the same conversation (session, chat and thread, an update's chat and thread, a publication's session); otherwise the import is refused. Files are written first, by digest and idempotently, so a file error leaves no row written | Old-engine test `a_live_import_never_touches_another_conversation_and_is_idempotent`: a colliding id is refused with nothing written, an added turn gets a stable id across two imports, and the other topic is unchanged. `j_flip_old.py`: a second active topic whose history is identical before and after R3, and a second import of the same bundle that changes nothing |
| 2 | A journal item could be lost between `claim` and its effect; the new engine skipped controls on recovery; the web route acknowledged `journaled` even when the flag store failed | Reservation is separate from confirmed application. `claim` reserves and `ack` confirms. Both engines first apply what they reserved and did not confirm (`unapplied`), controls included, then confirm each item. The old engine runs a journaled Telegram update only while it is `journaled` or carried back; an update that was exposed and became uncertain never runs again. A flag-store error is returned to the web or return client as an error (503). `at_rest` refuses while the outgoing engine has reserved items it has not applied | Flag test `a_crash_between_reservation_and_effect_loses_nothing_and_holds_the_handover`. Deterministic crash points right after the reservation in both engines: `j_flip.py` (new engine: a message, a return and a stop, each applied once after the restart) and `j_flip_old.py` (old engine: the message and the late return at the flip back) |
| 3 | One writer: a direct admission could straddle `begin`; the old engine's rest was only "no native turn running"; an unknown descriptor counted as "no external writer" | A direct admission is a lease (`admissions`). Its entry point confirms it (`release_direct`; in the old engine a guard on every hooked entry point); `at_rest` refuses while one is unconfirmed (since review r2: released by id, with no time limit). External-writer evidence now requires the session's descriptor and a probe answered after the handover hold was placed; otherwise there is none, and the conversation stays. **Old engine:** it cannot hold a native goal that continues by itself. Its hold is the flag (every input journaled from `begin`), and its rest is no native turn running **and no active goal**; R2 pauses the goal first. A Claude console conversation stays on its engine until the adapter gives evidence (M3) | Flag test `a_direct_admission_granted_before_the_handover_holds_rest_until_confirmed`; core test `an_external_writer_without_current_evidence_keeps_the_conversation` |
| 4 | A translated bundle could verify clean while obligations were lost (unknown states became `queued`, receipts empty, goal revision, budget and spend reset) | Every old state is mapped explicitly, and an unknown one stops the translation (`Unrepresented`). A state that may have been exposed becomes uncertain, and a stop-held original keeps the conversation stopped (also on the way back). Receipts come from the old engine's records. The goal keeps pause, revision, budget and spend both ways. Audience is kept. The destination is compared with what the old engine observed **before** translating, and with the originals the test sent | Bridge test `a_held_original_a_goal_with_spend_and_a_partial_delivery_survive_both_ways_and_unknown_states_stop`; `j_flip_old.py` compares each original's outcome with the pre-translation export |
| 5 | Entries lost content across engines (web text under `submit`; the late return on the way back) | One representation per entry point. The old engine journals web input with the canonical fields (text, client id, author, audience) beside its own request; the new engine reads either form. The late external return on the way back lands as the old engine's retained return, satisfied once | `j_flip_old.py` (late return at the flip back). **Open:** a real DaimonApp send in `j_flip_old.py` needs an old-engine fixture with an interaction profile; not done yet |
| 6 | The §2.1 parity matrix is incomplete | Matrix below. On the old engine, CI now also runs J6, J8, J9 and J11 with the flag configured. On the new engine, only the journeys the new core implements run (J1-J5, J7, J16 and the flip journeys). **Open:** J6, J8, J9 and J11-J14 on the new engine need the new core's modules and real adapters (M3) | ci.yml |
| Improvement | Report status and R2/R3 | Status above; R2 says what the hold is in each direction | runbooks |
| Improvement | Deterministic sync points | Crash points right after the reservation in both engines. A direct admission is held open across `begin` in the flag tests. The import → activation window is covered by `j_flip.py`, where the new process is killed right after the flip, before activation | as above |

## Adversarial review r2 (SabioAstra, on `110c8779`), how each point is resolved

Before the full text arrived, `118c7fcf` already ended the session's worker
before rest (`Core::end_writer`, `Rest.worker`) and confirmed a journal item
only on success; the table below covers the full review.

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | A direct admission stopped protecting the conversation after 10 s, while its handler could still write; `release_direct` released the oldest admission, not the finished one | No time limit: `Admission::Direct` carries an `id`, and the entry point releases exactly that id (`release_direct(id)`; in the old engine the guard keeps the `Route::Here(Some(id))` it was given). `at_rest` refuses while any admission is unreleased. A handler loses the right to write only by finishing or by its process ending: each engine releases its own admissions when it starts (`release_engine_admissions`, called by `EngineFlag::open` and the test entry's `Flag::open`). A handler that hangs keeps the conversation where it is until the handover lease aborts it | Flag test `rest_waits_for_each_admission_by_id_with_no_time_limit`: two admissions, the second released first (twice), the first held more than an hour of simulated time, rest refused until exactly the first is released, then an engine restart releases what it held. Property test updated |
| 2 | The journal confirmed effects that failed (`select_harness` fell into `unknown op` from the journal; the old engine acked after a failed return); after a crash past the effect, `set_goal` ran again | One implementation for direct and journaled controls (`control_core`, `control_request`, `select_harness` included); an unknown control is a permanent refusal (`CoreError::Rejected`). Every journal item is acked only when its effect is durable or refused for good; otherwise it stays reserved and is applied again before new items (both engines, since `118c7fcf`). The effect and the item's key are one commit: `Core::apply_once(now, "journal:<seq>", …)` records the key in the core's store in the same transaction as the control's effect (nested operations commit once), so a replay after a crash between effect and ack changes nothing. Telegram commands from the journal take the same path. The old engine's effects are already keyed by their own dedup (Telegram updates, web client ids, retained returns) | `j_flip.py` "journal controls": the first control fails before its effect (injected commit failure) and stays pending; it is applied and the engine dies before the ack; after the restart the goal has one revision; `select_harness` from the journal makes exactly one new session; the core's store holds `applied:journal:1` and `:2` |
| 3 | A flag error could reach the human as a received Stop (web control answered `ok, journaled`; the Telegram receiver moved its offset first) | The test entry's flag returns three outcomes (`Admit::Here(id)`, `Journaled`, `Failed`); every entry point (messages, returns, controls, stop, Telegram, outbound returns) answers `Failed` with 503 or keeps the item: the Telegram receiver advances its offset only after an update is applied or journaled, so a failed admission is delivered again. The old engine already kept an unadmitted update in its own store, undispatched | `j_flip.py` "never a received stop": with every flag write failing, a web stop gets 503 (neither `ok` nor `journaled`), a Telegram `/stop` stops nothing; once the flag works, Telegram delivers the stop again and it is applied, and the client's resent stop is applied |
| 4 | The translation lost state: R3 carried an `unanswered` original to run again; R2 produced no goal for an observed, paused native goal without a Gateway row | R3 names every core phase: `queued`/`retained_unsent` (proven never sent) run on arrival or stay held by a stop; `unanswered`, `accepted`, `submitting` and `uncertain` become `undetermined` (open, never run automatically); an unknown phase stops the translation. R2 reconciles M1's native goal observation with the Gateway row: an observed native goal's status, spend and budget win, and its objective digest must match the row's; an observed native goal without a row (M1 has only its digest), a native goal nobody read (`unknown`: export with `--native-goals`), or an unknown native status stops the translation before the owner changes | Bridge tests `an_observed_native_goal_is_reconciled_or_stops_the_translation` and `an_unanswered_or_exposed_original_is_never_carried_to_run_again`; `j_flip_old.py` now exports with the adapter's native goal read, both directions |
| 5 | An ordinary probe (a version check too) detached the person from the Claude console; one observation of zero clients did not keep a client from reattaching before the flip | Contract 1.3: `Probe` is read-only (kit and fixture never yield on it; the core ignores `ProbeResult.writer_yielded`). The yield is its own request, `YieldWriter { handover }`, answered by `WriterYielded { handover, evidence }`; the core asks it only under the handover hold (`Core::yield_writer`) and counts evidence only for the handover it asked, after the hold. The console sets a tmux `client-attached` hook that detaches anyone who attaches (with a message naming the handover), detaches every client, and reports none attached; the hook stays until the handover ends: an abort sends `YieldWriter { handover: None }` (or a new worker clears it on open), and after the flip the new owner's worker opens the console | `core_routes/journeys.py` "M4 claude-console" (real tmux): a person attached through a pseudo-terminal stays attached across two probes; under the hold the yield detaches them, a second attachment is refused while the hold lasts, and after the abort the person attaches again. Core test `an_external_writer_yields_only_for_the_current_handover_and_a_probe_is_never_evidence` |
| 6 | R3 could revert the person's shared `users` row (role, permission) changed during the migration | Into a live store, a shared row is referenced, not replaced: `users` is written with `INSERT OR IGNORE` and verified by its key only (`SHARED_ON_LIVE_IMPORT`) | Old-engine test `a_live_import_never_touches_another_conversation_and_is_idempotent` changes the person's role and permission between export and import and finds them unchanged after two imports |
| — | Close on the approved M3 (`a7768aae`) | Merged with true ancestry (`340257a0`), then master after the M3 squash (`316c7fce`); this round is on top of it | Branch history |
| — | J2 with the flag set to the old engine | CI step "J2 soak smoke with the engine flag set to the old engine" runs `parity_soak.py --smoke --strict` (faults included) through `scripts/engine_flag_old.sh`; the matrix row is updated | Local run with the debug build: 23 originals, every invariant held, every fault contained |

## §2.1 parity matrix on this branch

| Journey | Flag on old engine (same build) | Flag on new engine |
|---|---|---|
| J1, J3 | `ingress_io`, `original_delivery_io`, `media_steer_io`, `late_originals_io` | core journeys |
| J2 | `parity_soak.py --smoke --strict` through the flagged wrapper (CI) | core journeys |
| J4 | `routed_native_returns_io` | core journeys |
| J5, J7 | `stopping_io` | core journeys |
| J6 | `heartbeat_io --inbox/--mailbox` | `j06_attention.py` (attention module); `core_routes/journeys.py` J6 on every M3 route |
| J8 | `session_workspace_http_io`, `workspace_settle_io`, `topic_projection_io --migration` | `core_routes/journeys.py` J8 on every route (relocation, harness change) |
| J9 | `matrix_conversation_http_io` | `core_routes/journeys.py` J9 on every route |
| J10 static, J15 | excluded by §2.1 | excluded |
| J11 | `conversation_http_io` | `core_routes/journeys.py` J11 on every route |
| J12 | `provider_quota_io` | `core_routes/journeys.py` J12 on every route |
| J13, J14 | engine-independent scripts (no Gateway binary) | `core_routes/journeys.py` J13, J14 on every route |
| J16 | (new in M2) | core journeys, and `j_flip.py` with a flip at the correction |
| Flip | — | `j_flip.py` (core ↔ core), `j_flip_old.py` (real old engine ↔ core) |

## Exit round (after review r1)

- **Merges.**
  - `feat/m2-core` at 2a0ecaba (the J16 double-answer race fixed, one audience per turn, host reap).
  - `feat/m3-adapters` at 6f20af95 and later (the real Claude, Codex and ACP adapters, the kit, the attention module, contract 1.2).

  Conflicts were resolved in the contract version (1.2), `core_boundaries.py`, CI, the test entry, the harness and the ADR numbering (0007 M2, 0008 M4, 0009 M3). M3's part-audience steering yields to M2's one-audience-per-turn rule in `offer_steers`; that is for the M2/M3 owners to confirm.
- **Parity on the new engine.** The M3 route journeys (J4 both ways, J5, J6, J8-J15 on every route: claude-sdk, claude-console, codex and five ACP routes) pass with `CORE_JOURNEY_ENGINE=new`, so every entry point resolves the owner from the flag. CI runs them that way. J4 `j4_cross` now counts the correction's own delivery, not the context the return carries (M2 r3).
- **Point 5 closed.** `j_flip_old.py` adds a real DaimonApp send through the old engine with an interaction profile (`conversation_input_control_io.Inputs`). The send is made while the new core owns the entry conversation. It is journaled by the old engine and answered once on the new core at its place, with its text and author. After R3 it is `settled` in the old engine, and the old engine does not run it again.
- **Console conversations can move.** The Claude console adapter gives the evidence that its writer yielded: it detaches every tmux client and confirms none is attached. There is no evidence without the handover hold or without a probe after it. Checked in `core_routes/journeys.py` ("M4 claude-console: the console yields its writer for a handover").
