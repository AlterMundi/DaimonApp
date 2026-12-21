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

## Adversarial review r3 (SabioAstra, on `8d393224`), how each point is resolved

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | R3 resubmitted web originals the new engine had already exposed (`unanswered`, `accepted`, `submitting`, any unknown phase became `retained`), and a queued one of a stopped conversation | One classification for every surface (`back_of`): answered/resolved settled; uncertain, submitting, accepted and unanswered exposed (Telegram `undetermined`, web `uncertain`: open, never run again); interrupted/reconciliation interrupted; queued/retained_unsent carried only without a stop, otherwise `stop_held`; any other phase stops the translation before a bundle exists. A row whose table the base did not carry is carried with its columns instead of being dropped | Bridge test `web_originals_follow_the_same_classification_on_the_way_back`: web originals unanswered/accepted/submitting stay `uncertain` and are not in `carry_web`, a queued one is the only one resubmitted, a stop makes it `stop_held` with nothing carried, an unknown phase refuses. R3 runbook step 7 names what is carried |
| 2 | Telegram could advance its offset after a direct admission when `receive` or the control's commit then failed | The direct Telegram path applies each item in one core operation and returns its durable result (`telegram_item_applied`): an original under its update's dedup key, a command through `Core::apply_once` with key `tg:<update_id>` (also for the journal path, `journal:<seq>`). A transient store error keeps the offset before the update and ends the batch; a permanent refusal is logged and passed | `j_flip.py` "Telegram: a core failure after admission": the core's commit fails once for a message, a `/goal` and a `/stop` after each was admitted; each is delivered again and applied once (one original, goal revision 1, the topic stopped) |
| 3 | `/v1/attention`, `/v1/resolve` and `/v1/controller` wrote without the flag; a stop received by the owner was decided outside the flag transaction | Every writing route resolves its conversation and runs under an admission: attention offers and resolves are admitted like any return/control (journaled for the owner during a handover; the journal applies them with the same implementation: `attention::offer` under the producer's key, `resolve` as a control); a controller call needs a direct admission (`FlagStore::try_direct`, nothing journaled; otherwise 409); the attention module's own step writes only to conversations it holds a direct admission for, under the owner revision read under it (`daimon_attention::driver::run` with an `Ownership`; #1823). A stop is `FlagStore::stop_admit`: in one transaction a handover that has not flipped is aborted and the stop admitted; when the receiving engine owns the conversation the admission is direct and holds any new handover's rest until the stop is applied (both engines; the old engine's guard releases it) | `j_flip.py` "an alert between export and flip": journaled at the outgoing engine, applied once by the final owner, never by the outgoing copy. Flag test `a_local_stop_holds_rest_until_it_is_applied` |
| 4 | The old receiver dropped a web control (no `submit`); a retry could invert two human decisions | Both receivers dispatch by entry and kind. The old engine applies a journaled web control as the human's command in the conversation (`/stop`, `/goal …`, `/goal pause`, `/goal resume`) through a synthetic update whose id comes from the journal item, so it runs once; a web input carrying only the canonical fields is submitted under the entry's current binding; a control with no old-engine equivalent (`select_harness` to a new-engine harness, `relocate`, `resolve` of a core id) is refused for good and logged. Order: after a transient failure, both receivers leave the conversation's later items for the next pass, and the flag admits nothing directly for a conversation with a taken, unapplied item | `j_flip_old.py`: a `set_goal` sent to the new engine during R3 is applied by the old engine once. `j_flip.py` "two goals, the first failing": final objective B, revision 2. Flag test `a_direct_item_never_overtakes_an_unapplied_one` |
| 5 | `core_to_old` accepted a core bundle of another conversation, or with a wrong digest | Format, digest and the conversation (`CHAT:THREAD` of the base) are checked before any output | Bridge test `r3_refuses_another_conversations_bundle_and_a_wrong_digest` |
| 6 | R2 kept the Gateway row's token budget when the native read said "no limit" | An explicit `null` budget in the native read removes the row's limit in both spellings; a read without the field leaves it unknown (the row's) | Added to `an_observed_native_goal_is_reconciled_or_stops_the_translation` |

## Adversarial review r4 (SabioAstra, on `61256ec9`), how each point is resolved

Each blocker was reproduced before its fix, and each reproduction is now a test.

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | R3 lost a web message sent without `client_id` (the flag had a key, the original none; the bridge only knew `web:` keys) | Every web original has a stable identity from its admission: the test entry gives one (`entry-…`) when the client sends none, and keeps it in the body, so the original, the journal and R3 share it. The bridge also translates an existing web original without a key by its surface and its own id | `j_flip_old.py` (DaimonApp case): a message sent to the new core without a client id comes back to the old engine settled under that identity, once, with nothing carried and never run there. Bridge test `a_web_original_without_a_client_id_comes_back_by_its_own_id` |
| 2 | The same Telegram `/goal` applied twice (journal key `journal:<seq>`, direct key `tg:<id>`); a redelivery overtook an item still pending in the journal | A Telegram item's effect key is `tg:<update_id>` on both paths. A transport redelivery of an item already in the journal is admitted directly only once that item is applied; until then it is a journaled duplicate and keeps its place | `j_flip.py` "a /goal applied from the journal is not applied again when Telegram redelivers it" (the entry restarts from offset 0): revision stays 1. Flag test `a_redelivered_item_keeps_its_journal_position_until_applied` |
| 3 | Alerts confirmed and kept by no engine: the old receiver had no branch for `attention`; the new one turned a store error into a refusal | The old engine keeps an attention item as its own retained return (`engine_flag_returns`) and confirms the journal item only after that write; a turn then serves it once. The new engine's `attention::offer` keeps the core's error, so a store failure leaves the item in the journal | `j_flip_old.py` (DaimonApp case): an alert sent to the new core between export and flip is retained by the old engine and served by exactly one turn. `j_flip.py` "an alert between export and flip": the owner's first write fails, the item stays and is applied once |
| 4 | The old engine's `/goal` from a web control failed ("admission epoch missing") while the test passed | `take_journaled_update` now admits an update as the Telegram ingress does: its place in the ingress order and the human's stop epoch at admission, so commands that need the epoch work from the journal. The synthesized command carries the topic's real chat and sender. Its future is boxed in the journal loop. The journal item is confirmed after the command's dispatch, exactly like a typed command, which also tells the human its outcome in the topic | `j_flip_old.py`: `Ship the report` is read in the native session's goal state, with exactly one `thread/goal/set`, still one after a restart. The debug-only stack overflow on this path also hit the old engine's own `goals_io.py` (no flag), so it was not M4's. gdb at the overflow measured about 2.09 MB used, mostly `App::handle_command` (880 KB) and `App::process_update` (556 KB) poll frames of the unoptimised build. Tokio's default worker stack is 2 MiB; the runtime now sets 8 MiB explicitly (`WORKER_STACK_BYTES`), so debug and release run the same paths: `goals_io.py` and `j_flip_old.py` pass on both |

## Adversarial review r5 (SabioAstra, on `fad34fa8`), how each point is resolved

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | A DaimonApp message sent during R3 was confirmed without reaching the old engine: applying it called `command_input`, which admitted it again, was journaled behind itself and answered `journaled`, read as success | Applying a reserved journal item is separate from public admission: the old engine runs it inside `engine_flag::applying(conversation)`, where its entry points accept the item here instead of admitting it again (the reservation holds rest until the item is confirmed). A `journaled` answer while applying is never counted as applied | `j_flip_old.py` (DaimonApp case): a message sent from DaimonApp between verify and the flip back is captured under its id, its turn is answered once, and it runs once, also after a restart |
| 2 | An alert and a mailbox item with the same producer key became one journal item | The test entry admits an attention item under the module's identity, `attention:<kind>:<key>` | `j_flip_old.py` (DaimonApp case): an alert and a mailbox item sharing a key, each delivered twice during R3: two retained returns, each handed to a turn once, unchanged after a restart |
| — | Debug-build stack overflow | Measured under gdb and fixed: an explicit 8 MiB runtime worker stack (see review r4 point 4). It was not M4's: the old engine's own `goals_io.py` overflowed without any flag | `goals_io.py` and both `j_flip_old.py` cases pass with the debug and the release binary |

## Handover fixes found by the M5 rehearsal (PR #1537), carried here

Cherry-picked from `7f9ee1b7` (feat/m5-test-move) with its tests, adapted to this branch's admission code.

| Finding | Fix | Evidence |
|---|---|---|
| The retry sweep turned an imported `retained_unsent` original into `queued` while the copy was dormant, so R2 verify failed | The sweep skips conversations under a handover or dormant hold; the original is retried once the conversation is activated | Core test `an_imported_retained_original_stays_as_imported_until_activation_and_then_runs_once` |
| An instruction carried in the bundle and answered by the new core could run again on the old engine (C4) | R3 settles it (`accepted`) in the old store, in its row and its document | Bridge test `everything_the_contract_names_is_carried_both_ways` (instruction `in1`) |
| Web originals and carried instructions answered by the new core were missing from the old engine's history (C2) | Each becomes a turn of the history, as a Telegram one does | Same bridge test (turns `core:o-web-w2`, `core:o-instr-in1`) |
| An instruction journaled for the new engine carried no text | The old engine journals the instruction's text with it | `j_flip_old.py` "the old engine journals a session-request instruction with its text" |

## Adversarial review r6 (SabioAstra, on `4fecbb0e`), how each point is resolved

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | R3 lost the answer to an instruction created after the R2 export (the row was not in the base, so nothing settled it and no history was written) | R3 carries every instruction outcome by its stable id (`instruction_outcomes` in the bundle, covered by its digest). The old engine's live import reconciles it with the live row in the transaction that writes the history, and reads it back like any carried row (a discrepancy fails the import). The history turn is written whether or not the base carried the row | `j_flip_old.py` "session-request instruction": Beta moves before Alpha asks; the new core answers; after R3 the old row is `accepted`, one history turn holds the answer, and nothing runs again after a restart |
| 2 | R3 left exposed, unanswered or interrupted instructions queued (eligible for automatic recovery) and wrote an empty history for a dismissed one | Instructions follow the same classification as every original: answered → `accepted`; resolved/settled → `accepted`; resolved/dismissed and interrupted → `cancelled`; uncertain, submitting, accepted, unanswered and reconciliation → `uncertain` (never recovered automatically); queued and retained_unsent stay as the old store has them; an unknown phase refuses. A history turn only when an answer exists | Bridge test `instructions_follow_the_same_classification_on_the_way_back` |
| 3 | The history attributed another session's words to the human | The old engine journals the requesting session (from the request's authorship: `session_request` → caller) and its title; the new core keeps it in the original's module author (`session_request from <title> (<chat:thread>)`); R3 writes the history turn as `[from <author>] <text>`, and the continuity seed of R2 names that author instead of `human` | Bridge test `a_session_request_keeps_its_author_in_the_continuity_seed` (R3 then R2); `j_flip_old.py` checks the attributed history turn |

## Adversarial review r7 (SabioAstra, on `bdcdb298`), how each point is resolved

| # | Point | Resolution | Evidence |
|---|---|---|---|
| 1 | Alpha kept waiting for an answer Beta (on the new core) had completed: nothing fed the answer to the old engine's session-request return | When the new core answers an instruction of the old store, the test entry journals its result for the requesting conversation's engine (`instruction-result:<id>`, payload with the instruction, the stable history id `core:<original>`, the text, the answer and the native thread). The old engine binds the answer to a history turn of Beta's session under that id (the same row R3 later carries) and the instruction to that turn (accepted, bound to the other engine's native thread, no local execution binding), then records it through its existing result path (`routing::result`), which returns it to Alpha once. The new core's "answered" is the instruction's completion: its own claim when the answer carries one, otherwise the instruction covered with its requests completed. R3 also carries every answer (`carry_results`), applied the same way, idempotently | `j_flip_old.py` "session-request instruction": Alpha's request is returned with a return instruction as soon as the new core answers, and keeps the same return after R3 and a restart |
| 2 | An instruction queued on the new core (never sent to its harness) lost its way back: queued, then retained after a restart, and its re-admission was a journaled duplicate | R3 hands it back (`carry_instructions`, unless the human's stop holds it); the driver journals `{"carry_instruction": ID}`, and the old engine re-queues it if a restart retained it and dispatches it inside `engine_flag::applying` (its own reserved item, not admitted again), under its own id and place | `j_flip_old.py` "an instruction the new core never sent": Beta held on the new core, R3 while it waits: one run on the old engine, none on the new, one return to Alpha, unchanged after a restart. Bridge test `a_queued_instruction_is_handed_back_to_run_unless_stopped` |
| 3 | Authorship depended on timing (R2 gave `module:session_request` for an instruction whose requester the store had recorded) and on the text (`[from meeting notes] pending` read as attributed) | The words stay literal; authorship comes from the old store's own records: R2 names an instruction's author from `interaction_session_authors` by its input (`session_request from <chat:thread>`), the seed names a turn's author through the instruction bound to it (`local_turn`), and R3 binds the instruction to its history turn at import (or when the answer arrives) | Bridge test `authorship_comes_from_the_store_and_a_human_quote_stays_literal`; `j_flip_old.py` reads the seed of a second R2 after the round trip: `session_request from 100:7: …` |

## Review r8 (SabioAstra): cross-session obligations as one class

Part A found three more failures by varying when a request is exported and
which engine holds the requester when the answer arrives. Part B proposed a
design that closes the class; this branch implements it instead of another
per-case patch.

**Invariant.** Each admitted cross-session obligation keeps one identity,
author, promised destination and one responsible for its next step; while open
it can be found; when its executor emits a progress or terminal result, the
requester's owner of the moment applies it once and records the receipt; the
executor's effect and the requester's receipt name the same event; restarts,
duplicate deliveries and owner changes on either side keep those references.

| Where | What |
|---|---|
| Ledger (`daimon-engine-flag`, `obligation.rs`) | In the store both engines and the driver share: `obligations` (id = the requester's request id, requester, executor, executor's instruction, structured author, state) and `obligation_events` (versioned envelope: stable `event_id` per logical effect, kind `progress` / `final_unconfirmed` / `completed`, body, emitter, receipt, deliverer). `register_obligation` and `emit` are idempotent and refuse two contents under one id; `pending_events(engine)` gives the events whose requester that engine owns with no handover in progress; `deliver` records the receipt once (a second delivery returns the first), only by the requester's owner, and returns the obligation on `completed`. Nothing of it lives in either engine's copy of a conversation, so moving either conversation needs no export of it |
| Emitters | Old engine: a session request journaled for the other engine registers its obligation (`routing::dispatch`); a helper on the old engine whose requester is owned elsewhere emits its result (`session_requests::returned`) instead of returning locally. New core (test entry): each answer to an instruction of an obligation is emitted with the disposition the helper declared (its `<daimon-result>` claim: `completed`, `deferred` → progress, none → `final_unconfirmed`); nothing is fabricated. Derived from the core's durable answers, idempotent: no in-memory set. (Core-to-core consultation returns keep their own path; they never cross engines) |
| Receivers | Old engine (`deliver_obligation_events`): under a direct admission of the requester, `engine_flag_cross_return` admits the return under `cross:<event>` (a redelivery finds it: the receipt), returns the request on `completed` (progress and unconfirmed finals leave it open, as the old engine's own path does), dispatches it, records the receipt. New core: the return original under `event:<event>` (deduplicated), receipt = its id |
| Continuity | A session request row is the requester's: an executor's live import never replaces it (`SHARED_ON_LIVE_IMPORT`). R2 names the request in the executor's original (`session_request <request> from <chat:thread>`), so the helper can declare it. R3 of a requester that received a result on the new core applies it with the old engine's receiver (review r9, below). R3 of an executor still hands back instructions never sent (`carry_instructions`); its answers return through the ledger |
| Removed | R3 `carry_results` and the `instruction_result` journal items; the old engine binding a helper's answer from the requester's side (`engine_flag_instruction_answered`); the fabricated `completed` declaration; the test entry's `forward_instruction_results` sweep with its in-memory set |

**Tests.** `crates/daimon-engine-flag/tests/obligations.rs` (property, 256
cases): random emissions, deliveries, duplicate deliveries, crashes between a
receiver's effect and its acknowledgement, requester moves and stops; every
event ends with one stable receipt from the requester's owner of the moment,
matching the requester's effect; the same id never names two contents.
`j_flip_old.py` cross-session table (real old engine and new core):

| Row | Covers |
|---|---|
| Beta on the new core, request after its flip, declared completion | r7 point 1 (Alpha returned once, same return after Beta's R3 and a restart); Beta's literal history back and a later R2 naming Alpha's session (r6, r7 point 3) |
| Beta on the new core, request before its export | r8 A1: Beta back never reverts Alpha's receipt |
| Beta on the new core answers without a declaration | r8 A3: evidence returned, the request stays open, as on the old engine |
| Alpha moves while Beta works on the old engine, Beta answers after the flip | r8 A2: the result reaches Alpha on the new core once; Alpha's R3 returns its own request with that return |
| Same, Beta answers during Alpha's handover | r8 A2 (pending held during the handover, delivered after the flip) |
| An instruction the new core never sent | r7 point 2 |

Rounds 4-6 keep their reproductions as named cases: `j_flip_old.py` DaimonApp
case (web without client id, attention kind and key, message during R3),
`j_flip.py` (Telegram redelivery, controls in order, flag failure, attention
failure), bridge tests (phase classification, authorship, budgets).

## Review r9 (SabioAstra): one event id, the same executable return before and after R2/R3

SabioAstra kept the shared ledger and found four failures, all from one
missing guarantee: **an event id must identify the same executable return
before and after R2/R3.** The oracle now follows the event id to the text
Alpha's harness received, on either engine, and counts the deliveries.

| Finding | Change |
|---|---|
| 1. R3 lost a return Alpha had not read (receipt recorded, original still queued on the new core; the old store got a `core:` reference and no instruction) | R3 carries each `event:<id>` original as `cross_returns` (event, request, completion, executor, text, execution phase). The import applies it with the old engine's own receiver function (`cross_return_on`, the one the live receiver uses) in the import transaction: Alpha's real instruction under `cross:<event>`, its author, text and phase (answered → `accepted` bound to its history turn; never sent → `retained_unsent`, handed back as `carry_instructions` `cross:<event>` and run once there; exposed → `uncertain`), and a completed request linked to that local id. The import's read-back resolves `cross:<event>` to that instruction and compares id, text and the request's link |
| 2. A receipt write failing after the effect, then a move, doubled the return | R2 carries an old-store return whose author records `cross_engine_event` under `event:<event>`, the key the new core's live receiver uses; R3 resolves `cross:<event>` likewise. A retry in either direction finds the existing return (its phase kept) and records it as the receipt |
| 3. A late result reverted a withdrawn request after Alpha's stop | `cross_return_on` looks for an existing return first (a retry is a receipt), then applies the native path's checks in the same transaction: the request must still be `requested` (read from its column, as `session_return` does) and in the current admission epoch. Otherwise nothing is admitted and the ledger records `suppressed:<reason>` as the receipt; the event's body stays as Beta's evidence and a suppressed completion does not return the obligation. The cross-engine return is dispatched under its own admission rule (`session_input_allowed_on`: the request and the caller's parent are checked; the helper ran on the other engine) |
| 4. Parts and coverage confused | One event per logical result and obligation: the old engine by the native result id, the new core by turn, with the parts in order (`body.parts`, each with its own delivery id) once all are there. The disposition is computed once by one function both engines call (`daimon_engine_flag::disposition`, which the old engine's `result_status_on` now uses, over the shared declaration reader `daimon_engine_flag::declaration`, the old `worker_result`): a declaration that does not cover the instruction returns nothing. The reference fixture declares once, at the end of its last part |

Removed: `request_outcomes` (bridge and import), the per-delivery emission,
the old engine's own copy of the declaration reader and its `Coverage` type,
the test entry's own declaration parser, the leftover diagnostic printing in
`j_flip_old.py`. The flag crate's hand-written name tables and row decoders
gave way to serde names and `json_object` reads (budget room for the shared
reader).

**Tests.** `j_flip_old.py` cross-session table, debug and release old engine
(each row counts what Alpha's harness received, old and new engine):

| Row | Covers |
|---|---|
| Alpha held on the new core gets the result unread, then moves back | r9 1: one instruction on the old engine under the event id, request linked to it, read once there, never on the new core |
| The old engine applies the result and loses the receipt; Alpha moves | r9 2: the new core's retry finds R2's original under `event:<id>`; received once |
| The new core applies the result and loses the receipt; Alpha moves back | r9 2 reverse: the old engine's retry finds R3's instruction; received once |
| Alpha stops, Beta answers late | r9 3: `suppressed:request withdrawn`, request stays withdrawn, no instruction, nothing received |
| Beta's result arrives while Alpha is in its own turn | read once (steered) |
| Beta answers in two parts | r9 4: one event, one return with both parts in order |
| Completion declared without covering the instruction, Beta on either engine | r9 4: no event, request open |

plus the r7/r8 rows above, now with the same count. The ledger property test
keeps each engine's returns under its own key and carries them by the R2/R3
rule (it fails if R2 keeps the old key); `a_cross_session_return_keeps_its_event_id_both_ways`
(bridge tests) runs the cut against the real new-core store.

## Review r10 (SabioAstra): withdrawals and portable routes across the move

Both findings were the open items reported with r9.

| Finding | Change |
|---|---|
| 1. The new core delivered a result to a request Alpha had withdrawn (withdrawn on the old engine before the move; or stopped on the new core after it, then resumed) | The ledger holds each obligation's admission epoch and its withdrawal (`state = withdrawn`, `withdrawn_at`). Every session request is registered when it is dispatched, whichever engine runs it. A stop on the old engine records the withdrawal at once (`reconcile_withdrawals` after `interaction_withdraw_session_requests`), and each pass of the old engine reconciles both ways: a request withdrawn here, or of an earlier admission epoch, withdraws the obligation; one withdrawn in the ledger is withdrawn here. The emitter reconciles before it emits. A stop on the new core withdraws the conversation's obligations under the core's own lock (`control_core` → `withdraw_requested_by`). Both receivers look for the existing return first; otherwise a withdrawn obligation gets `suppressed:request withdrawn` and no return (old engine: `cross_return_on`; new core: the check and the admission in one call under the core's lock, so a stop is never interleaved). R3's import reconciles the ledger with the store the same way. A completion never returns a withdrawn obligation |
| 2. R3's import failed for a portable session ("Interaction target is not an owned bound session") | `continuity import --config` loads the old engine's profile: the interaction config with the store's per-session routes (`interaction_profile_on`, the same resolution the live engine uses) is passed to `cross_return_on`, and the engine flag store gives the withdrawals |

**Tests.** `j_flip_old.py` rows (both counted at Alpha's harness, on either
engine and through the Claude worker): withdrawal on the old engine before
the move, and on the new core after it (zero reads, also after a resume and
restarts of both engines; the old store's row follows the ledger); Alpha a
portable session (Claude worker bound to its route, no Codex thread): R3
completes and the worker reads the pending event once, still once after a
restart. The ledger property test adds a withdrawal at any point: an event
not applied before it is suppressed with no return on either engine, one
applied keeps its receipt, the obligation's state follows the model.

## Review r11 (SabioAstra): obligations from acceptance, a stop durable first, the admission guard

| Finding | Change |
|---|---|
| 1. A scheduled request survived a stop after Alpha moved (it entered the ledger only at dispatch) | The obligation is registered when the request is accepted, a scheduled one included (`session_request` in `app/session_requests.rs`); the old engine's pass brings any open request the ledger lacks in by id, and R2's export with the profile (`continuity export --config --topic`) registers the topic's open requests before it moves. Dispatch reconciles the ledger's withdrawals first and never sends a request that is no longer requested, a released scheduled one included. The second write at dispatch is gone |
| 2. The new core confirmed a stop whose withdrawal write failed | `control_core` writes the withdrawal before the stop: a failed write refuses the stop, which the client or the journal sends again, so a confirmed stop always has its withdrawal (nothing pending to recover). The receiver reads the obligation by id (`FlagStore::obligation`) and leaves the event pending when that read fails; a return that already exists keeps its receipt |
| 3. A failed step after the direct admission held Beta's handover | `confirm_on_drop` is installed right after `admit`, before anything fallible |

**Tests** (`j_flip_old.py`): a scheduled request withdrawn by a stop on the
old engine, and after Alpha moved to the new core (stop, resume): zero runs on
Beta, zero reads on Alpha, also after a restart (it fails with the
registration paths disabled); the stop on the new core whose first withdrawal
write fails: refused, then confirmed with it, the result suppressed; a
dispatch failing after its admission: once the fault is gone Beta reaches
at-rest and moves with no engine restart (it fails with the guard after the
failing step), and Alpha reads the result once.

## Review r12 (SabioAstra): a stop whose withdrawal fails stays pending

| Finding | Change |
|---|---|
| With Alpha on the new core and the withdrawal write failing, a single /stop was lost: `control_core` turned the store failure into `CoreError::Rejected`, which the journal settled as applied and Telegram passed (offset advanced) | The withdrawal's failure is a storage failure, retryable all the way to the entry point (`withdraw_requested_by` returns a transient `CoreError`). The journal keeps the stop pending (and the conversation's later items wait behind it); Telegram keeps its offset and delivers the same update again. The same stop applies once the store recovers |

**Tests** (`j_flip_old.py`, one stop sent once, through the journal and
directly through the new core's Telegram): while the write fails Alpha is not
stopped, the obligation stays open and a later Alpha message does not run;
after the store recovers the same stop leaves Alpha stopped, the obligation
withdrawn and Beta's reply read zero times, also after restarts of both
engines. Both fail with the error made definitive again.

Done now from the follow-up below: a dispatch reads its own obligation by id
(`EngineFlag::withdrawn`) instead of reconciling every open request.

### Follow-ups before any real conversation moves (not M4 blockers)

- **(a) Reconciliation cost.** The old engine's 250 ms pass (`reconcile_withdrawals`) reads every open session request of the store and every open and withdrawn obligation of the ledger, and registers the open requests by id; the per-topic registration also runs at R2's export (`continuity export --config --topic`). Measure its latency on a representative inventory (open requests and obligations of a real body) before moving real conversations; if it shows, run the full pass less often or only for conversations in or after a handover, keeping the per-topic one at R2 and the by-id read at dispatch.
- **(b) Schema migration.** Flag stores created before review r10 lack `obligations.epoch` and `obligations.withdrawn_at` (`CREATE TABLE IF NOT EXISTS` adds no column), and obligation reads fail on them. Before reusing such a store, migrate both columns in one transaction and verify that obligation ids, events and receipts survive; a rehearsal with a fresh store needs nothing.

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
