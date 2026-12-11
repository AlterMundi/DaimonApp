# Core rewrite M0: inventory and parity baseline

Status: **M0 measured 2026-12-11; the points of the adversarial review of 2026-12-11 are adopted (§7); the reviewer re-checks before M0 exits** (exit
criterion of M0, [core-spec §5](core-spec.md#5-milestones)). This document fills
[core-spec §3](core-spec.md#3-evaluating-the-mechanisms) with measurements and
records the parity baseline of [§2.1](core-spec.md#21-parity-journeys-what-gates-each-step).
M0 touches no live conversation, so no start condition of §0 applies to it.

Everything here was read without writing: each body's Gateway journal was opened
`mode=ro` inside one read transaction that was rolled back, with
[`scripts/core_m0_inventory.py`](../scripts/core_m0_inventory.py). It made no
owner-socket call and no restart, and it read no message text. Only counts and
shapes are recorded.

Body abbreviations used in every per-body list: **IT** ITACA (CompAII), **EM**
Emma, **OL** Oliva, **EK** Eko, **PX** Pixin, **CA** Calipso, **C1** C-137,
**NO** Noodles. "30 d" means rows whose newest timestamp column falls in the 30
days before the read. For tables without a timestamp it means rows joined to a
turn started in those days, and where neither exists the figure is all-time
rows and is marked so.

## 1. What was measured

### 1.1 Bodies and stores

All eight bodies that run a Gateway were reached and read between
2026-12-11T07:00:41Z and 07:00:46Z. The 2026-12-10 fleet receipts put every body
on `gateway-2026.12.10.17` except ITACA, which now runs `gateway-2026.12.11.1`
(same code, plus one config block). Each body has one Gateway journal with the
same 117 tables.

| Body | Access | Surfaces | Journal | Sessions | Active 30 d | Turns 30 d | Failed 30 d | Turns 30 d by harness | Sessions with a Codex thread id | Sessions with >1 human |
|---|---|---|---:|---:|---:|---:|---:|---|---:|---:|
| ITACA (CompAII) | local | Telegram + web | 313.2 MB | 73 | 53 | 10042 | 1615 | codex 7224, claude 2463, antigravity 225, goose 71, qwen 36, muse 16, minimax 7 | 59 | 0 |
| Emma | VM on ITACA (`incus exec`) | web | 3.5 MB | 4 | 4 | 173 | 4 | codex 170, claude 3 | 4 | 0 |
| Oliva | VM on ITACA (`incus exec`) | Telegram + web | 29.2 MB | 62 | 42 | 894 | 25 | codex 871, claude 23 | 58 | 0 |
| Eko | remote VM (SSH) | Telegram + web | 25.1 MB | 109 | 47 | 559 | 64 | codex 491, claude 68 | 98 | 0 |
| Pixin | container on the children's host (SSH + `incus exec`) | web | 1.7 MB | 1 | 1 | 20 | 1 | codex 17, claude 3 | 1 | 0 |
| Calipso | same | web | 1.6 MB | 1 | 1 | 17 | 0 | codex 16, claude 1 | 1 | 0 |
| C-137 | same | web | 2.1 MB | 3 | 2 | 36 | 6 | codex 35, claude 1 | 3 | 0 |
| Noodles | same | web | 1.8 MB | 1 | 1 | 31 | 7 | codex 30, claude 1 | 1 | 0 |

Fleet: 254 sessions. Every one of them has `selection_harness` NULL, and 225
carry a `codex_thread_id`.

### 1.2 Side stores (sizes only)

The journal's sidecar directories (`.files`, `.voice`, `.visual`) hold
attachments and voice captures. These are contractual under §2: originals with
attachments, and voice captures with their transcripts.

| Body | files | voice | visual | Claude console profiles |
|---|---|---|---|---:|
| ITACA (CompAII) | 200 (27.7 MB) | 115 (100.1 MB) | 137 (156.2 MB) | 69 |
| Emma | 27 (33.6 MB) | 10 (1.7 MB) | — | 6 |
| Oliva | 9 (0.1 MB) | 2 (1.2 MB) | 7 (6.7 MB) | 63 |
| Eko | 21 (11.9 MB) | 14 (10.4 MB) | 14 (15.2 MB) | 109 |
| Pixin | 0 (0.0 MB) | 2 (0.4 MB) | — | 3 |
| Calipso | 0 (0.0 MB) | 9 (3.2 MB) | — | 3 |
| C-137 | 8 (27.5 MB) | 4 (0.6 MB) | — | 5 |
| Noodles | 2 (17.9 MB) | 11 (3.6 MB) | — | 3 |

### 1.3 Gaps (not measured, not guessed)

- **Journals do not cover 30 days.** The Gateway's journal lines span
  IT 2026-12-10→2026-12-11, EM 2026-11-17→2026-12-10, OL 2026-12-04→2026-12-10, EK 2026-12-05→2026-12-11, PX 2026-12-10→2026-12-10, CA 2026-12-10→2026-12-10, C1 2026-12-10→2026-12-10, NO 2026-12-05→2026-12-10. ITACA's system journal is volatile and holds about 11 hours.
  Log-based use (owner-socket calls, Telegram command use) is therefore not
  measured; §5 lists the shapes that were seen.
- **The owner socket keeps no per-call record.** Its use appears only as
  audit actions (G39).
- **Native harness stores** (Codex threads and goals, Claude sessions and
  console state, ACP workers) were not read. Their sizes and session counts
  belong to M1's export.
- **ITACA-only stores outside the journal** were not inventoried: the
  dashboard store, the Bot API traffic meter (53 MB), the `goals/` and
  `handoffs/` directories, and the worker registries.
- **No timestamp, no 30-day figure.** Some tables have neither a timestamp
  nor a turn reference (for example `live_context`, `interaction_workflows`,
  `interaction_session_requests`). They are reported as all-time rows.
- **Incident cost** is taken from A.2 and A.2.1 and from the fleet receipts of
  2026-12-08 to 12-10. No new incident audit was run.

## 2. Keep / rebuild / drop

Each row is one mechanism. Its store evidence and per-body figures are in §2.1.
The clause column cites the continuity contract (C1-C12), the core objects
(A.3), the review log (§10, B1-B5 and I1-I5), the failure-class core rules
(A.2.1) or the daimon-matrix specification the verdict serves. The daimon-matrix
documents cited are the [foundation](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/foundation/daimon-matrix.md)
endpoints (`/human`, `/we`, `/tribe`),
[tribe-conversation](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/tribe-conversation.md),
[tribe-membership](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/tribe-membership.md)
and the [mailbox cutover](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/runbooks/mailbox-cutover.md).

| # | Mechanism | Serves | Incidents | Verdict | Clause |
|---|---|---|---|---|---|
| G1 | Human originals, ingress order and receipts | C4, C5 | F10, F13, F14 | **rebuild** (first reading said keep) | C4; A.3 Original, Queue; review B2 |
| G2 | Answer delivery and projection to surfaces (results, delivery parts, message bindings, topic publications) | C2, C4 | F14, F15, F12 (no retention bound: 64k publication rows and 73k message-binding rows on ITACA) | **rebuild** | C2, C4; A.3 Result and Delivery (per destination and part); review B2, B3; F12 core rule |
| G3 | Sessions, turns and native session binding | C3 | F2, F9 | **rebuild** (as first reading). Until A.3 exists, the harness of a conversation is resolved from the adapter's effective binding; if that evidence disagrees with the journal, the discrepancy is recorded and the conversation is held before its move | C3; A.3 Session; §4 invariant "harness never taken from a default" |
| G4 | Continuity seeds on harness change | C3 | — | **keep** the seed (core `open(seed?)`), carried with identity, state and receipts and never consumed by a provoked turn; **drop** codex_project_lineage and claude_model_activations (unused on 8 bodies) | C3; A.3 Session ("a harness change opens a seeded new session") |
| G5 | Workspace and relocation | C12, C3 | F8, F9 | **rebuild** as the required adapter operation `relocate` | C12; A.3 `relocate`; F9 core rule |
| G6 | Project checkpoints in Gateway | C2 ("its checkpoint"), C11 | — | **drop** the empty Gateway store; the checkpoint is the project revision plus the work record, and the proof that they recover where and how to continue stays (M1 B5 checkpoint case) | C11; C2; §2 (B5) |
| G7 | Goals | C5, C8 | F6 | **rebuild** (as first reading) | C5; A.3 Goal and `goal_sync`; review B4 |
| G8 | Bounded goal delegation (a scoped, revisioned grant to change another session's goal) | C5, C8 | F6 | **rebuild** | C5, C8; A.3 Goal and Controller; review B3, B4. Acceptance: the outcomes of `tests/goal_delegation_io.py` stay in J5 (grant scope and revision, revocation takes effect, pause keeps spend, the delegate gets no wider operation). `Consultation + goal_sync` qualifies only if it checks the grant's revision and scope when it executes |
| G8b | Goal retries | none | F6 (same paths) | **drop** | A.3 Goal ("the core never schedules work for it") |
| G9 | Stop: global admission epoch, per-input epoch capture, per-conversation stop | C8 | F1, F4 | **rebuild** per-conversation stop as `interrupt` plus durable pause; the global epoch and the per-input epoch capture are dropped | C8; A.3 `interrupt`, Goal pause; review B4; #1454 |
| G10 | Heartbeat and attention returns | C4 (attention returns are originals of a module author) | F1, F2, F10 | **rebuild small** as a module (as first reading) | A.3 (module originals, Result written once); F10 core rule; daimon-alerts |
| G11 | Matrix inbox, mailbox and Tribe publication (C6) | C6 | F7, F11 | **keep** as a module over core events; **drop** interaction_matrix_results (unused) | C6; tribe-conversation §14-§15; tribe-membership §6.1-§6.2; mailbox cutover runbook |
| G12 | Old Tribu attention socket | C6 (superseded) | — | **drop, conditional**: removed only after J9's Tribu outcomes run on the effective membership path and the configured callers are checked | tribe-membership §6.1 (delivery to the being through its address); G11 replaces it |
| G13 | Nexus execution route (requests, receipts, executions, bindings) | none measured | — | **drop** | no C-item; no request in 30 days on any body |
| G13b | Ingress context capture and target validation (the perspective captured with an original, rechecked against speaker and topic at dispatch) | C2, C4 | — | **rebuild** as a field of the Original, set at reception | C2, C4; A.3 Original (author, audience and return address fixed at reception); review B3. Decisive test: queue an original, change the view, dispatch, and check that the original keeps its captured perspective and its audience, and that a changed speaker or topic is refused |
| G14 | Static target and arbiter lists | C6 | F7 | **drop** | C6; tribe-membership §6.1 ("Host configuration does not add a sibling") |
| G15 | Provider fallback | none (breaks C3) | F3 | **drop** (as first reading) | C3; A.3 ("the adapter never chooses another provider"); #1440 |
| G16 | Quota refusal and provider exhaustion | C3, C4 | F3 | **rebuild** as Result `refused_before_work` and a `probe` field | A.3 Result, `probe`; review I2; J12 |
| G17 | Harness admission and routing (today: Codex-versus-portable paths and per-harness × surface admission) | C3, C4 | F2, F5, F8, F9 | **rebuild** as one admission and one adapter contract routed by declared capabilities; the duplicate paths are dropped | A.3 descriptor and operations; §4 |
| G18 | Steer of a running turn | C4 | F5, F13 | **rebuild** as one queue rule with attempt ids; the per-kind, per-harness and per-mode rules are dropped | C4; A.3 Turn and `steer`; review B2 |
| G19 | Per-turn Matrix body-status check | C1 | F11 | **rebuild**: last verified binding, asynchronous recheck, fail closed with none | C1; A.3 `open`; F11 core rule |
| G20 | Session requests, consultations, handoffs and arbiter | C6, C4, C5 | F6, F14 | **rebuild** as A.3 Consultation | C6; foundation `/we`; tribe-membership §6.1 (encargos); review B3; J4, J16 |
| G21 | Workflows (fan-out from the general to topics) | C4, C5 | F14 (a) | **drop** as a separate mechanism for new work; its function is a set of Consultations. Before a conversation with an "active" workflow moves, its pending obligation, return recipient and what was already delivered are carried, or its closure is shown; a late return satisfies the original obligation once | A.3 Consultation; review B3; C5 |
| G22 | Conversation creation, enrollment and fork | C2, C12 | — | **keep** as core "create conversation" (with optional seed for a fork); tables rebuilt | C2, C12; A.3 Conversation, Session seed |
| G23 | Human tasks | none directly (foundation `/human.tell`) | F12 (no age bound) | **rebuild** as a module with an age bound | foundation `/human`, `/human.tell`; F12 core rule |
| G24 | Questions and clarifications | none | — | **drop** the mechanism; historical questions and answers are carried as history | unused in 30 days on 8 bodies; no open obligation (§2.1) |
| G25 | Voice originals and live context | C4 (a voice original and its attributed transcript are in the bundle, §2) | F12 (b), F13 (b) | **rebuild** live context as a voice module with a size bound; the voice original is kept as an Original attachment with its transcript | C4; §2 bundle; F12 core rule |
| G26 | Observer and activity cards | C8 (visibility only) | F15 | **rebuild** as a bounded projection module (as first reading) | A.3 projections; F15 core rule; J13 |
| G27 | Integrator stream | C2, C6 (the integrating conversation's view of its topics) | F12 (no bound: 59k rows on ITACA) | **rebuild** as a consumer of the core event outbox; drop the table | A.3 Event outbox; tribe-membership §6.1 (integrating conversation) |
| G28 | Team board | none | — | **drop** | unused on 8 bodies |
| G29 | Merge | none | — | **drop** | unused on 8 bodies |
| G30 | Repetition guard in Gateway | none in Gateway | — | **drop** from Gateway; the brake stays in the adapter | review B4 ("repetition/spend brake stays in the adapter") |
| G31 | Failure supervision (failure storms, circuits, silence) | C8 (the human sees that work stopped) | — | **rebuild** as an alert producer module fed by Result events | A.3 Result, Event outbox; daimon-alerts (§9) |
| G32 | Artifacts and publications | C7, C9 | — | **keep** as a module; audience becomes a per-audience projection | C7, C9; review B3 |
| G33 | Instance lease (one writer per store) | §4 one writer | — | **rebuild** as one writer per native session plus Hold | §4 invariant; A.3 Hold; §6.1 |
| G34 | Scoped maintenance and native writer holds | C5, C8 | — | **rebuild** as A.3 Hold (renewable lease, orphan recovery) | A.3 Hold; §6.6 |
| G35 | Audit log | none by itself | F12 (no bound) | **rebuild** as the event outbox with an age bound; drop observation-only actions | A.3 Event outbox; F12 core rule |
| G36 | Paired human and participants | C2 | — | **keep**: one paired human per conversation | C2; tribe-conversation §9 (humans participate through their daimons); §6.4 |
| G37 | Titles, topic catalog and attachments collector | C2, C4 | — | **keep** as conversation attributes and Original attachments | C2, C4; §2 bundle (attachments opened after restore, B5) |
| G38 | Telegram transport and commands | C2 | F15 | **keep** as a transport (TeleDaimon absorbed, §9); command names are mechanisms | C2; §4 transports; F15 core rule |
| G39 | Owner socket and control commands | C8, C10 | F4 | **rebuild** as typed CLI and MCP operations | C10; §7.3 |

Totals: 41 mechanisms, each counted once by its primary verdict (the first
bold word of its row).
- 7 keep: G4, G11, G22, G32, G36, G37 and G38.
- 23 rebuild: G1, G2, G3, G5, G7, G8, G9, G10, G13b, G16, G17, G18, G19, G20,
  G23, G25, G26, G27, G31, G33, G34, G35 and G39.
- 11 drop: G6, G8b, G12 (conditional), G13, G14, G15, G21, G24, G28, G29 and
  G30.

Inside a primary verdict, G4, G9, G11, G17 and G18 drop parts of
themselves, and G25 keeps the voice original. After review, G8 and G13 were each split in two (§7), which is why
the count went from 39 to 41.

### 2.1 Evidence per mechanism

- **G1 Human originals, ingress order and receipts.** Store: conversation_inputs, interaction_sources, original_ingress_order, incoming_updates, general_telegram_originals, native_input_receipts, telegram_acceptance_reactions, telegram_reaction_lifecycle, telegram_reaction_settlements, telegram_turn_answers, original_status_lines, original_supervision_status; keys original_delivery, held_original_notice, stalled_queue_seen, delivery_failure_notice. Used (IT / EM / OL / EK / PX / CA / C1 / NO): conversation_inputs 30 d: 1150 / 183 / 122 / 201 / 5 / 2 / 16 / 25. Open at read time: uncertain 8 / 0 / 0 / 1 / 0 / 0 / 0 / 0; retained_unsent 19 / 0 / 0 / 1 / 0 / 0 / 0 / 0; preparation_unconfirmed 15 / 7 / 1 / 6 / 0 / 2 / 2 / 0. The function is kept and is the core. Twelve tables and four key families carry it today; none is migrated as a table. Export (M1) must carry every open `uncertain`, `retained_unsent` and `preparation_unconfirmed` original with its receipts.
- **G2 Answer delivery and projection to surfaces (results, delivery parts, message bindings, topic publications).** Store: interaction_results, interaction_deliveries, interaction_delivery_parts, interaction_delivery_requests, interaction_message_bindings, interaction_requests, interaction_request_links, interaction_instructions, interaction_session_authors, conversation_returns, late_original_packets, general_deliveries, topic_publications, topic_publication_parts, topic_projection_turns, handoff_messages; keys private_projection*, interaction_presentation_gap, telegram_entry_projection. Used (IT / EM / OL / EK / PX / CA / C1 / NO): interaction_results 30 d: 2704 / 21 / 240 / 132 / 0 / 0 / 4 / 0; topic_publications rows: 64475 / 10 / 4191 / 3912 / 0 / 0 / 0 / 0; handoff_messages rows: 72782 / 0 / 5334 / 4589 / 0 / 0 / 0 / 0; late_original_packets rows: 26 / 0 / 0 / 2 / 0 / 0 / 0 / 0. A result is addressed from the originals it covers; projections are bounded and rebuildable (§2 proportionality).
- **G3 Sessions, turns and native session binding.** Store: sessions, turns, conversation_entry_generations, native_collections, native_recovery_baseline, interaction_native_messages, claude_native_renewals; keys execution_root, active_session, native_recovery_warned. Used (IT / EM / OL / EK / PX / CA / C1 / NO): sessions: 73 / 4 / 62 / 109 / 1 / 1 / 3 / 1 (fleet 254); active in 30 d: 53 / 4 / 42 / 47 / 1 / 1 / 2 / 1; turns 30 d: 10042 / 173 / 894 / 559 / 20 / 17 / 36 / 31; failed turns 30 d: 1615 / 4 / 25 / 64 / 1 / 0 / 6 / 7. `selection_harness` is NULL on 254 of 254 sessions; `codex_thread_id` is set on 225. No session records its harness as a field: the harness is derived per path, which is the F9 class, measured on every body. The journal logged about 9,000 "Native output recovery remains pending" warnings in six days on Oliva and on Eko (G3 is the noisiest mechanism in the logs).
- **G4 Continuity seeds on harness change.** Store: claude_continuity_seeds, claude_continuity_seed_deliveries, new_topic_harness, codex_project_lineage, claude_model_activations. Used (IT / EM / OL / EK / PX / CA / C1 / NO): seeds pending: 47 / 3 / 60 / 102 / 0 / 1 / 3 / 1; consumed: 17 / 1 / 1 / 4 / 1 / 0 / 0 / 0; codex_project_lineage and claude_model_activations: 0 rows on every body. 217 seeds written at the move to the Claude pool are still pending, which means those conversations have not resumed since. They are in-flight C3 state: each is carried with its identity, state and receipts. No turn is provoked to consume one.
- **G5 Workspace and relocation.** Store: topic_workspace_migrations, sessions.topic_folder; key topic_workspace_settled. Used (IT / EM / OL / EK / PX / CA / C1 / NO): migrations committed: 60 / 4 / 61 / 108 / 1 / 1 / 3 / 1; planned with harness codex: 5 / 1 / 1 / 3 / 1 / 1 / 3 / 1; sessions with own folder: 68 / 4 / 61 / 109 / 1 / 1 / 3 / 1 of 73 / 4 / 62 / 109 / 1 / 1 / 3 / 1. Emma (1), the four children (all 6 of their migrations), ITACA (5), Oliva (1) and Eko (3) have committed migrations planned for `codex`. The children's generals have been served by Claude since 2026-12-10, so their next relocation meets the F9 shape unless the plan reads the harness from the session record. No failure from this was observed. 5 sessions on ITACA and 1 on Oliva have no folder of their own.
- **G6 Project checkpoints in Gateway.** Store: project_checkpoint_deltas, project_checkpoint_recovery. Used (IT / EM / OL / EK / PX / CA / C1 / NO): 0 rows on every body. Gateway never stored a checkpoint. A git revision represents it if, together with the work record, it recovers where and how to continue; that proof is kept (M1 B5 recovers the checkpoint after restore), and the empty tables go.
- **G7 Goals.** Store: gateway_goals, interaction_goal_controls, goal_control_attempt_receipts, interaction_goal_inputs, goal_failure_observations, goal_recovery_alert_outbox; keys goal_turn, goal_intent, goal_attribution, claude_goal_condition, goal_recovery_backend (native goal stores of each harness: not read). Used (IT / EM / OL / EK / PX / CA / C1 / NO): goal controls rows: 306 / 0 / 3 / 4 / 0 / 0 / 0 / 0; control receipts 30 d: 80 / 0 / 3 / 2 / 0 / 0 / 0 / 0; failure observations 30 d: 67 / 2 / 22 / 13 / 0 / 0 / 6 / 7; goal_turn keys: 915 / 1 / 25 / 28 / 0 / 0 / 2 / 0; gateway_goals: 0 rows on every body. Goal state is spread over six tables, five key families and each harness's native store; gateway_goals itself is empty everywhere.
- **G8 Bounded goal delegation.** Store: goal_delegations (with interaction_goal_controls carrying the delegation revision). Used (IT / EM / OL / EK / PX / CA / C1 / NO): goal_delegations rows: 1 / 0 / 0 / 0 / 0 / 0 / 0 / 0. One row is little use, but it is the only proof of what a delegation authorizes: a consultation shows who asked for work, not a current grant to change the target's goal. `tests/goal_delegation_io.py` stays in J5 with its outcomes. M0 first said drop; corrected after review (§7).
- **G8b Goal retries.** Store: goal_retries. Used: rows 10 / 0 / 0 / 0 / 0 / 0 / 0 / 0, 0 in 30 d.
- **G9 Stop: global admission epoch, per-input epoch capture, per-conversation stop.** Store: stop_operations; keys stop_admission_epoch, stop_input_epoch, stopped_turn. Used (IT / EM / OL / EK / PX / CA / C1 / NO): stop_operations rows: 4 / 0 / 0 / 0 / 0 / 0 / 0 / 0; stop_input_epoch keys: 8007 / 0 / 1448 / 1363 / 0 / 0 / 0 / 0; stopped_turn keys: 10 / 0 / 0 / 0 / 0 / 0 / 0 / 0; audit stop_order_interrupt: 3 / 0 / 0 / 0 / 0 / 0 / 0 / 0. About 10,800 originals still carry a captured stop epoch (the F1 class).
- **G10 Heartbeat and attention returns.** Store: keys heartbeat_execution, heartbeat_control, heartbeat_producer, heartbeat_production_recovery, heartbeat_resources (+ heartbeat_sysops, heartbeat_window_renewal on ITACA); mailbox_observations. Used (IT / EM / OL / EK / PX / CA / C1 / NO): heartbeat_execution keys: 16 / 16 / 16 / 16 / 16 / 16 / 16 / 16 (a bounded ring of 16 per body); producer/control state on every body. The store keeps no heartbeat history beyond 16 executions per body, so 30-day use is not measurable from the store; it runs on all 8 bodies (receipts of 2026-12-10).
- **G11 Matrix inbox, mailbox and Tribe publication (C6).** Store: interaction_matrix_inbox, interaction_matrix_requests, interaction_matrix_results, conversation_matrix_publications, conversation_matrix_publication_retention, mailbox_observations, distribution_jobs; key matrix-inbox-cursor. Used (IT / EM / OL / EK / PX / CA / C1 / NO): inbox 30 d: 83 / 12 / 37 / 17 / 8 / 9 / 10 / 10; matrix requests 30 d: 18 / 0 / 1 / 0 / 0 / 0 / 0 / 0; publications rows: 3 / 1 / 3 / 1 / 3 / 1 / 3 / 3; interaction_matrix_results: 0 rows everywhere. The only Gateway path between beings that is used on all 8 bodies.
- **G12 Old Tribu attention socket.** Store: tribu_admissions; key tribu_thread; config [tribu]. Used (IT / EM / OL / EK / PX / CA / C1 / NO): rows: 4 / 0 / 0 / 0 / 0 / 0 / 0 / 0, 0 in 30 d. Dependent: `tests/tribu_io.py` in J9, which also protects pause, deadline, single admission, restart without replay and the handling of an undetermined turn; receiving a message over Matrix covers only part of that. Callers (read 2026-12-11): `[tribu]` is configured only on ITACA (mode `interaction`, the Tribu human path), and its socket was listening with no connected client at read time. Beyond Gateway's own config templates, the only files that name it are daimon-matrix experiment state from October. No other body configures it.
- **G13 Nexus routes.** Store: nexus_bindings, nexus_requests, nexus_receipts, nexus_executions, nexus_input_context; config [[nexus.routes]]. Used (IT / EM / OL / EK / PX / CA / C1 / NO): requests: 3 / 0 / 0 / 0 / 0 / 0 / 0 / 0 (all time) (0 in 30 d); input captures 30 d: 20 / 0 / 0 / 0 / 0 / 0 / 0 / 0. The 20 captures in 30 d are not orphans: `input_prompt` reads the capture when it prepares the original's text, and `validate_input_target` checks at dispatch that it still belongs to the same speaker and topic (`src/app/nexus.rs`). Both run whether or not a Nexus request follows. That function is G13b; only the execution route is dropped. M0 first dropped both; corrected after review (§7).
- **G14 Static target and arbiter lists.** Store: config interaction.targets, matrix_targets, arbiter_topics. Used (IT / EM / OL / EK / PX / CA / C1 / NO): Journal: "interaction.matrix_targets is ignored" at every start on ITACA, Oliva and Eko. Already ignored at run time; only the config and its parser remain.
- **G15 Provider fallback.** Store: provider_fallbacks; audit provider_fallback_*. Used (IT / EM / OL / EK / PX / CA / C1 / NO): rows: 4 / 0 / 0 / 0 / 0 / 0 / 0 / 0 (all returned); audit provider_fallback_started: 4 / 0 / 0 / 0 / 0 / 0 / 0 / 0.
- **G16 Quota refusal and provider exhaustion.** Store: general_quota_refusals, provider_exhaustion. Used (IT / EM / OL / EK / PX / CA / C1 / NO): quota refusals: 4 / 0 / 0 / 0 / 0 / 0 / 0 / 0 (all time); exhaustion records: 1 / 0 / 0 / 1 / 0 / 0 / 0 / 0 (all time); Eko journal: 10 usage-limit turn failures (ERROR) in 6 days.
- **G17 Codex-versus-portable paths and per-harness × surface admission.** Store: direct_topic_turns, interaction_direct_parents, routed portable stores; config interaction.{claude,antigravity,antigravity_matrix,muse,minimax,qwen}_foreground. Used (IT / EM / OL / EK / PX / CA / C1 / NO): direct topic turns 30 d: 1201 / 1 / 607 / 256 / 0 / 0 / 0 / 0. Turns 30 d by harness (IT / EM / OL / EK / PX / CA / C1 / NO): codex 7224 / 170 / 871 / 491 / 17 / 16 / 35 / 30; claude 2463 / 3 / 23 / 68 / 3 / 1 / 1 / 1; antigravity 225 / 0 / 0 / 0 / 0 / 0 / 0 / 0; goose 71 / 0 / 0 / 0 / 0 / 0 / 0 / 0; qwen 36 / 0 / 0 / 0 / 0 / 0 / 0 / 0; muse 16 / 0 / 0 / 0 / 0 / 0 / 0 / 0; minimax 7 / 0 / 0 / 0 / 0 / 0 / 0 / 0. Names the M3 adapter set: Claude and Codex on every body; Antigravity, Goose, Qwen, Muse and MiniMax only on ITACA.
- **G18 Steer eligibility rules.** Store: audit turn_steered. Used (IT / EM / OL / EK / PX / CA / C1 / NO): turn_steered (all time): 2348 / 0 / 212 / 541 / 0 / 0 / 0 / 0.
- **G19 Per-turn Matrix body-status check.** Store: no table (turn start path). Used (IT / EM / OL / EK / PX / CA / C1 / NO): Every turn start. On the four children the Matrix body daemon did not answer `runtime.status` on 2026-12-10 (children receipts).
- **G20 Session requests, consultations, handoffs and arbiter.** Store: interaction_session_requests, interaction_session_withdrawals, arbiter_consultations, interaction_handoff_acknowledgements, interaction_handoff_acknowledgement_audience, interaction_handoff_clarifications, conversation_request_order. Used (IT / EM / OL / EK / PX / CA / C1 / NO): session requests rows: 795 / 0 / 7 / 9 / 0 / 0 / 0 / 0 (open "requested": 21 / 0 / 1 / 3 / 0 / 0 / 0 / 0); withdrawals rows: 6263 / 0 / 0 / 0 / 0 / 0 / 0 / 0; arbiter consultations: 11 / 0 / 0 / 0 / 0 / 0 / 0 / 0 (all time). Withdrawals (6,263 on ITACA) outnumber requests eight to one and are never pruned (F12).
- **G21 Workflows (fan-out from the general to topics).** Store: interaction_workflows; key workflow_return_local. Used (IT / EM / OL / EK / PX / CA / C1 / NO): rows: 211 / 4 / 50 / 56 / 0 / 0 / 2 / 0; still "active": 0 / 2 / 40 / 49 / 0 / 0 / 1 / 0; workflow_return_local keys: 5230 / 21 / 119 / 47 / 25 / 23 / 28 / 25. 89 workflows are still "active" on Oliva (40) and Eko (49). The label does not tell live work from an old record. The mechanism is retired for new work. Before each affected conversation moves (40 on Oliva, 49 on Eko, 2 on Emma, 1 on C-137), its pending obligation, the recipient of the return and what was already delivered are carried, or its closure is shown. A late return satisfies the original obligation exactly once.
- **G22 Conversation creation, enrollment and fork.** Store: interaction_creations, interaction_creation_receipts, interaction_enrollments; audit fork_*. Used (IT / EM / OL / EK / PX / CA / C1 / NO): creations: 38 / 3 / 28 / 5 / 0 / 0 / 2 / 0 (all time); forks requested: 6 / 0 / 6 / 0 / 0 / 0 / 0 / 0.
- **G23 Human tasks.** Store: human_interactions, human_interaction_messages. Used (IT / EM / OL / EK / PX / CA / C1 / NO): rows: 242 / 14 / 87 / 128 / 2 / 1 / 3 / 3; 30 d: 83 / 14 / 40 / 34 / 1 / 0 / 0 / 2; pending: 0 / 4 / 22 / 72 / 1 / 1 / 0 / 2. Used on every body. 102 tasks are pending with no bound, 72 of them on Eko.
- **G24 Questions and clarifications.** Store: question_messages, question_answers, interaction_clarifications, interaction_handoff_clarifications. Used (IT / EM / OL / EK / PX / CA / C1 / NO): question rows: 7 / 0 / 0 / 0 / 0 / 0 / 0 / 0 (0 in 30 d); clarifications: 0 everywhere. Open obligations (ITACA, read-only, 2026-12-11): 3 turns asked questions, 2 were answered, and the third turn is `cancelled` (newest question 2026-10-10). No question obligation is open. The originals and the historical answers are carried as history. Dependent: `tests/questions_io.py` (no journey).
- **G25 Voice originals and live context.** Store: interaction_voice_inputs, live_context; key foreground_context_local; sidecar <journal>.voice, .telegram-voice; ASR cache. Used (IT / EM / OL / EK / PX / CA / C1 / NO): voice inputs: 12 / 0 / 0 / 0 / 0 / 0 / 0 / 0 (all time); live_context rows: 67 / 2 / 0 / 27 / 1 / 4 / 3 / 8; voice sidecar files: 115 / 10 / 2 / 14 / 2 / 9 / 4 / 11. 30-day use of live context is not measurable from the store (no timestamp).
- **G26 Observer and activity cards.** Store: interaction_observer_attempts, interaction_observer_checks, interaction_observer_cards, interaction_observer_activity; separate activity service. Used (IT / EM / OL / EK / PX / CA / C1 / NO): observer attempts 30 d: 69 / 1 / 5 / 5 / 0 / 0 / 0 / 0; uncertain: 9 / 0 / 0 / 1 / 0 / 0 / 0 / 0. Not used on the four children.
- **G27 Integrator stream.** Store: integrator_stream, integrator_stream_backfills (trigger-fed from source tables). Used (IT / EM / OL / EK / PX / CA / C1 / NO): 30 d: 41047 / 635 / 3272 / 2302 / 50 / 30 / 89 / 76. Already event-shaped: a single trigger writer in the same transaction, which is the outbox pattern.
- **G28 Team board.** Store: team_tasks, team_task_marks. Used (IT / EM / OL / EK / PX / CA / C1 / NO): 0 rows on every body.
- **G29 Merge.** Store: merge_operations, merge_legs, merge_executions. Used (IT / EM / OL / EK / PX / CA / C1 / NO): 0 rows on every body.
- **G30 Repetition guard in Gateway.** Store: topic_repetition_replies, topic_repetition_trips. Used (IT / EM / OL / EK / PX / CA / C1 / NO): replies recorded: 133 / 0 / 3 / 18 / 0 / 0 / 0 / 0 (all time); trips: 0 on every body. It never tripped. It records reply excerpts with no bound.
- **G31 Failure supervision (failure storms, circuits, silence).** Store: turn_failure_incidents, turn_failure_reasons, turn_failure_streaks, turn_circuit_incidents, topic_failure_alerts; key silence_supervision. Used (IT / EM / OL / EK / PX / CA / C1 / NO): circuit incidents: 14 / 0 / 0 / 1 / 0 / 0 / 0 / 0 (all time); failure incidents: 21 / 0 / 0 / 4 / 0 / 0 / 0 / 0 (all time); ITACA journal: 2 "Failure storm: topic circuit opened" in 11 h. Used only on ITACA and Eko.
- **G32 Artifacts and publications.** Store: interaction_artifacts, interaction_artifact_jobs, interaction_artifact_blobs, interaction_artifact_audiences; artifact store; audit artifact_delivery_*. Used (IT / EM / OL / EK / PX / CA / C1 / NO): artifacts 30 d: 137 / 24 / 497 / 360 / 2 / 0 / 15 / 3; artifact deliveries (all time): 48 / 0 / 597 / 385 / 0 / 0 / 0 / 0.
- **G33 Instance lease (one writer per store).** Store: app_instance_lock, app_instance_process. Used (IT / EM / OL / EK / PX / CA / C1 / NO): 1 lease row per body.
- **G34 Scoped maintenance and native writer holds.** Store: keys scoped_maintenance, native_writer_hold. Used (IT / EM / OL / EK / PX / CA / C1 / NO): scoped_maintenance keys: 13 / 0 / 0 / 0 / 0 / 0 / 0 / 0.
- **G35 Audit log.** Store: audit_log. Used (IT / EM / OL / EK / PX / CA / C1 / NO): 30 d: 8291 / 78 / 1047 / 820 / 29 / 26 / 28 / 24; of ITACA's 12,387 rows, 6608 are native_model_profile_observed.
- **G36 Paired human and participants.** Store: users; turns.from_user_id; conversation_inputs.human_id. Used (IT / EM / OL / EK / PX / CA / C1 / NO): users: 1 per body; distinct turn authors: 1 / 1 / 1 / 1 / 1 / 1 / 1 / 1; multi-author sessions: 0 / 0 / 0 / 0 / 0 / 0 / 0 / 0. §6.4 risk not found: no conversation has more than one human author on any body.
- **G37 Titles, topic catalog and attachments collector.** Store: keys session_title_owner, topic_catalog, collector_attachment; sidecar <journal>.files, .visual. Used (IT / EM / OL / EK / PX / CA / C1 / NO): title keys: 59 / 3 / 50 / 20 / 0 / 0 / 2 / 0; collector_attachment: 812 / 1 / 16 / 26 / 0 / 0 / 2 / 0.
- **G38 Telegram transport and commands.** Store: incoming_updates; key last_update_id, telegram_identity. Used (IT / EM / OL / EK / PX / CA / C1 / NO): incoming updates 30 d: 3600 / 0 / 807 / 545 / 0 / 0 / 0 / 0. Emma and the four children are web-only (no updates).
- **G39 Owner socket and control commands.** Store: no per-call table; audit actions session_cd, owner_session_preferences, session_binding_repaired, conversation_route_recovery. Used (IT / EM / OL / EK / PX / CA / C1 / NO): audit session_cd: 5 / 0 / 0 / 0 / 0 / 0 / 0 / 0; conversation_route_recovery: 5 / 0 / 0 / 0 / 0 / 0 / 0 / 0. 30-day call counts are not measurable: the socket keeps no per-call record and journals are short (gap, §1.3).

### 2.2 Where M0 changes the first reading of §3

- **Human original delivery: keep → rebuild.** The function is C4 and stays.
  Today it is twelve tables and four key families with an open `uncertain` /
  `retained_unsent` / `preparation_unconfirmed` tail on four bodies, and
  F10, F13 and F14 all ran on its paths. A.3 replaces that shape.
- **"Measure" row resolved.** Team board, merge and questions are unused, so
  they are dropped. Workflows are dropped as a mechanism, because their
  function is Consultation. The integrator stream becomes an outbox consumer.
  Observer and live context become bounded modules. Voice originals become
  core attachments.
- **Rows the first reading did not have:** continuity seeds (G4), project
  checkpoints (G6), goal delegation (G8) and goal retries (G8b), the old Tribu
  socket (G12), the Nexus route (G13) and the ingress context capture (G13b),
  human tasks (G23), the repetition guard (G30), failure
  supervision (G31), the audit log (G35) and the paired human (G36).
- **Confirmed as read:** native session binding, goals, heartbeat, provider
  fallback, global Stop, static lists, duplicate paths, the body-status check,
  steer rules, answer target, activity cards and per-harness admission.

### 2.3 Who depends on a dropped mechanism

| Dropped | Who uses it | What replaces it |
|---|---|---|
| G8b goal retries | ITACA only (10 retries, none in 30 d) | nothing: the core never schedules work for a goal. Goal delegation (G8) is **not** dropped, and its J5 results stay |
| G12 Tribu attention socket | ITACA config `[tribu]` (no client connected at read time; no other body configures it); journey J9 (`tribu_io.py`) | the effective membership path (G11). Before the socket is removed, J9's Tribu outcomes (pause, deadline, single admission, restart without replay, undetermined turn) must pass on that path and the configured callers must be checked again |
| G13 Nexus execution route | ITACA config `[[nexus.routes]]` (3 requests ever, none in 30 d) | nothing for the route itself. The captured perspective and target check it shared are kept as G13b |
| G14 static lists | config on ITACA, Oliva and Eko (already ignored at run time) | live signed membership (C6) |
| G15 provider fallback | none since #1440 | quota is a refusal (G16) |
| G21 workflows | the integrating conversations of ITACA, Oliva, Eko, Emma and C-137; 92 still "active" (OL 40, EK 49, EM 2, C1 1) | Consultations for new work; per affected conversation, the pending obligation, the return recipient and what was delivered are carried, or closure is shown, before it moves |
| G24 questions | ITACA, none in 30 d (no open obligation); `tests/questions_io.py` | none; historical questions and answers are carried as history |
| G28, G29 team board, merge | nobody (0 rows) | — |
| G30 repetition guard | nobody (it never tripped) | the adapter's brake (review B4) |

## 3. In-flight state M1's bundle must carry

Counted at read time (IT / EM / OL / EK / PX / CA / C1 / NO). These are open records that a move would
otherwise lose (C3, C4, C5):

- Originals: `uncertain` 8 / 0 / 0 / 1 / 0 / 0 / 0 / 0; `retained_unsent` 19 / 0 / 0 / 1 / 0 / 0 / 0 / 0; `preparation_unconfirmed` 15 / 7 / 1 / 6 / 0 / 2 / 2 / 0. General deliveries `retained_unsent`: 3 / 1 / 0 / 1 / 1 / 0 / 0 / 0.
- Continuity seeds pending: 47 / 3 / 60 / 102 / 0 / 1 / 3 / 1.
- Session requests still `requested`: 21 / 0 / 1 / 3 / 0 / 0 / 0 / 0. Workflows `active`: 0 / 2 / 40 / 49 / 0 / 0 / 1 / 0.
- Human tasks pending: 0 / 4 / 22 / 72 / 1 / 1 / 0 / 2.
- Observer attempts `uncertain`: 9 / 0 / 0 / 1 / 0 / 0 / 0 / 0.

## 4. Parity baseline (J1-J15)

**M0 commit: `eba543c6`** (master, 2026-12-11; built and serving on ITACA as
`gateway-2026.12.11.1`). Master has since moved to `62761a13`, which changes
only `docs/core-spec.md`. Run: [Rust qualification 48724361716](https://github.com/AlterMundi/DaimonApp/actions/runs/48724361716).
Attempt 1 failed one job, text-io-interaction, in `semantic_routing_io.py`,
which is outside J1-J15. The rerun of that job (attempt 2) was green. Every job
that carries a journey script succeeded. The only steps of those jobs allowed
to fail without failing the job are cache saves.

**Result: J1-J15 all pass at the M0 commit. No known failure is recorded.**
Rule 5 matters here: a journey that passes without exercising its class proves
nothing about it. The last column says, for each class, whether the scripts
exercise it today, as read from the test code.

| Id | Protects | Classes | Implemented by (CI job) | Measured by | Result at `eba543c6` | Class exercised today? |
|---|---|---|---|---|---|---|
| J1 | C4 | — | `parity_soak.py --smoke --strict` (job text-io-soak-lifecycle); `ingress_io.py` (text-io-questions); `original_delivery_io.py` (text-io-artifacts); `late_originals_io.py` (text-io-conversation) | Soak invariants over all originals and over steady traffic: `lost_original`, `unsafe_replay`, `partial_marked_complete`, `no_visible_status_or_reply`, `reply_without_native_terminal`; each script exits 0 | **passes**: 23 originals, every invariant 0, `held=True` | — (the lost last-part acknowledgement case does not exist yet; M1 adds it) |
| J2 | C4, C5 | F1 | Parity soak faults, each once in `--smoke` | Per fault: invariants held and the topic serves again | **passes**: `worker_crash`, `gateway_restart`, `telegram_restart`, `acp_reconnect`, `quota_refusal`, `expired_permits`, `deploy_rollback` all `held=True serves_after=True` | F1 **not exercised** here: no fault advances a stop epoch. F1 is covered by J7 (global Stop refused, no epoch change) |
| J3 | C4 | F5, F13 | `media_steer_io.py`, `conversation_live_response_http_io.py` (text-io-conversation); `ingress_io.py` steer modes (text-io-questions) | Exit 0 | **passes** | F13(a) partly (the accepted and stalled steer modes of ingress_io); F13(b), a voice clip steered into a Claude-served general, **not found** in these scripts; the lost steer acknowledgement case is M1 |
| J4 | C2, C4 | F14 | `session_requests_io.py`, `handoff_direct_work_io.py` (text-io-interaction); `routed_native_returns_io.py`, `workflow_native_returns_io.py` (text-io-native-returns); `late_originals_io.py` (text-io-conversation) | Exit 0 | **passes** (text-io-interaction failed on attempt 1 in `semantic_routing_io.py`, which is not a J4 script, and passed on rerun; recorded as a flake) | F14(b), a late packet of web-only originals, **not exercised** (rule 5: M1 adds it); consultation in both directions: M1 |
| J5 | C5, C8 | F6 | `goal_controls_io.py`, `goal_activation_io.py`, `goal_delegation_io.py`, `goal_recovery_io.py`, `goal_inspection_io.py`, `goal_objective_repair_io.py`, `warm_controller_io.py` (text-io-native-returns) | Exit 0 | **passes** | F6 outside a Gateway turn **not exercised**: `warm_controller_io.py` reaches the controller through a turn-local access file. The combined J5/J7 sequence is M1. The delegation outcomes of `goal_delegation_io.py` stay in J5 (G8) |
| J6 | C4 | F1, F2, F10 | `heartbeat_io.py` plain (text-io-native-returns), `--inbox`, `--mailbox`, `--terminal-recovery` (text-io-matrix); `heartbeat_review_io.py` (text-io-native-returns) | Exit 0 | **passes** | F10 (`retained_unsent` then a generic settlement) **not exercised**: no test mentions `retained_unsent` (rule 5: M1 adds it). F2 (a general with no Codex thread) not found |
| J7 | C8 | F4 | `stopping_io.py` (text-io-soak-lifecycle) | Exit 0 | **passes**: "global Stop refused on Telegram, terminal and owner socket with no fence, operation or epoch change; per-topic Stop still works" | F4 exercised as a refusal. Pause across restart and lease expiry: M1 |
| J8 | C3, C12 | F8, F9 | `workspace_settle_io.py`, `topic_projection_io.py --migration` (text-io-artifacts); `session_workspace_http_io.py` (text-io-conversation); `topic_harness_migration_io.py` (activity) | Exit 0 | **passes** | F9 (migration of a Claude-served general) **not exercised** (rule 5: M1 adds it) |
| J9 | C6 | F7, F11 | `matrix_conversation_http_io.py` plain and `--funded`, `matrix_publication_http_io.py`, `foreground_signed_io.py` (text-io-matrix); `tribu_io.py` (text-io-soak-lifecycle) | Exit 0 | **passes** (the matrix-host job was skipped by the path filter; the same scripts ran in text-io-matrix) | F11 (a stalled body-status call) **not exercised** (rule 5: M1 adds it). `tribu_io.py`'s outcomes (pause, deadline, single admission, restart without replay, undetermined turn) move to the effective membership path before G12 is removed |
| J10 | C1 | — | `standing_identity_parity_io.py`, `standing_identity_render_io.py` (text-build); `harness_identity_appendix.py static` (text-workers) | Exit 0 | **passes** | — |
| J11 | C2, C7 | — | `conversation_http_io.py`, `gateway_client_conformance_io.py --holodeck` (text-io-conversation); `topic_projection_io.py` (text-io-soak-lifecycle, and `--external` in text-io-artifacts); `artifacts_io.py`, `artifact_return_io.py`, `artifact_projection_io.py` plain and `--external` (text-io-artifacts) | Exit 0 | **passes** | — |
| J12 | C3, C4 | F3 | `provider_quota_io.py` (text-io-conversation); soak fault `quota_refusal` | Exit 0; fault held | **passes** | F3 exercised (the test asserts that no other provider is called and no fallback is recorded). Quota after acceptance (review I2): M1 |
| J13 | C4, C8 | F15 | `activity_io.py` (activity) | Exit 0 | **passes** | F15 exercised (bot-wide cooldown, bounded share, coalescing) |
| J14 | C4 | F12 | `tests/interaction_asr.py` (speech-rendering) | Exit 0 | **passes** | F12(b) exercised (uncertain provider jobs and reservations); F12(a) belongs to daimon-matrix |
| J15 | C3 | F16 | `adapters/claude/human-waiting-test.py`, `adapters/claude/seat-proxy-test.py` (text-workers) | Exit 0 | **passes** (Claude only) | F16 exercised for Claude (`test_a_stripped_hook_environment_still_reaches_the_seat_proxy`); other adapters from M2 |

**Soak latency at the M0 commit.** These numbers come from the CI smoke run on
a hosted runner with `TELECODEX_TEST_WAIT_SCALE=6`, so they are informative
and are **not** the M3 latency baseline. Added first-text p95, cold/warm:
claude-sdk 0.7/390.0 ms, claude-console 2938.2/365.8 ms, acp-qwen 279.8/261.9 ms,
codex 719.7/516.8 ms. The soak marks every route "exceeded" against its 250 ms
budget. M3 needs a baseline from a non-smoke soak on a quiet host (Q8).

**Rule 6 (unconditional gate) is not yet true.** CI's `scope` job selects the
journey jobs by path: a docs-only change runs none of them, and the
`matrix-host` job was skipped at the M0 commit.

## 5. Journal shapes (WARN and ERROR)

Message shapes only: digits are folded to N and key=value fields are cut.

| Body | Window (UTC) | Lines | WARN | ERROR | Most frequent shapes |
|---|---|---:|---:|---:|---|
| ITACA (CompAII) | 2026-12-10T19:49 → 2026-12-11T06:47 | 59 | 8 | 10 | WARN: interaction.matrix_targets is ignored: Matrix destinations are the being's live signed tri (7); ERROR: Released a stale reservation of an idle topic; dispatching the stalled original again (7); ERROR: Failure storm: topic circuit opened; automatic rounds withheld (2) |
| Emma | 2026-11-17T16:16 → 2026-12-10T21:21 | 46 | 8 | 3 | WARN: Committed conversation voice preparation unconfirmed; no automatic retry (7); ERROR: turn failed for SessionKey { chat_id: N, thread_id: N }: Your access token could not be re (1); WARN: recovered N interrupted turns and N busy sessions from a previous process (1) |
| Oliva | 2026-12-04T21:51 → 2026-12-10T21:21 | 9158 | 9134 | 9 | WARN: Native output recovery remains pending; no input replayed (8970); WARN: Topic projection retained without confirmed publication (139); ERROR: getUpdates failed: telegram getUpdates request failed: error sending request: operation ti (8) |
| Eko | 2026-12-05T02:18 → 2026-12-11T01:17 | 9661 | 9446 | 192 | WARN: Native output recovery remains pending; no input replayed (9221); ERROR: getUpdates failed: telegram getUpdates request failed: error sending request: operation ti (96); WARN: codex stderr: WARNING: proceeding, even though we could not create PATH aliases: operation (93) |
| Pixin | 2026-12-10T13:40 → 2026-12-10T21:21 | 10 | 0 | 0 | — |
| Calipso | 2026-12-10T13:49 → 2026-12-10T21:21 | 7 | 0 | 0 | — |
| C-137 | 2026-12-10T13:52 → 2026-12-10T21:21 | 8 | 0 | 0 | — |
| Noodles | 2026-12-05T09:19 → 2026-12-10T21:21 | 9 | 0 | 0 | — |

## 6. Questions put to the adversarial reviewer, and their resolution

The review of 2026-12-11 answered each question (§7).

1. **Q1 Counting by store, not by use.** Answered: G13 and G8 had dependents
   the store counts did not show. Both verdicts are corrected (G13 → G13 +
   G13b, G8 → G8 + G8b). G6, G12, G24 and G30 stand, with the conditions
   added to their rows.
2. **Q2 Seeds pending.** Each seed is carried with its identity, state and
   receipts. No turn is provoked to consume one (G4).
3. **Q3 Checkpoint.** A git revision is the checkpoint if, together with the
   work record, it recovers where and how to continue. That proof is kept and
   the empty table goes (G6).
4. **Q4 Goal delegation.** It is a rebuild in C5/C8, and J5 keeps its results
   (G8).
5. **Q5 Tribu socket.** Retired only after J9's Tribu outcomes run on the
   effective membership path and the callers are checked (G12).
6. **Q6 Active workflows.** The mechanism is retired for new work. Each
   affected conversation carries its obligation or shows its closure before
   it moves (G21).
7. **Q7 Harness as a field.** The harness is resolved from the adapter's
   effective binding. A discrepancy is recorded and holds that conversation
   before its move (G3).
8. **Q8 Baselines M0 could not give.** The functional baseline and the
   declared gaps are accepted. Frequencies that cannot be observed stay
   unknown: no 30-day wait and no per-call instrumentation of the owner
   socket. Latency is measured on a quiet host for M3.
9. **Q9 Multi-human.** One human per conversation is enough for this
   migration. Authorship and audience stay recorded per original (G36, A.3).

## 7. Adversarial review of 2026-12-11 and how each point was resolved

Reviewer: SabioGPT (Astra), reading this document at `1f337583` together with
M1. The review is a design and code reading, with no live controls exercised.
Its verdict: the inventory of the eight bodies and the J1-J15 baseline are
accepted, and M0 exits once the two blocking verdicts are corrected. The full
review is kept in the maintainers' private operations record.

| # | Point | Resolution | Where |
|---|---|---|---|
| R1 (blocking) | G13 dropped a function with a live consumer: 20 ingress captures, read by `input_prompt` and checked by `validate_input_target` even when no Nexus request follows | **Adopted.** Split into G13 (execution route, drop) and G13b (perspective captured with the original and target validation, rebuild as a field of the Original). Decisive test: queue an original, change the view, dispatch, and check that the captured perspective and audience are kept | G13, G13b; §2.3 |
| R2 (blocking) | G8 would delete the only proof of what a goal delegation authorizes (grant scope and revision, revocation, pause keeps spend, no wider operation) | **Adopted.** G8 is a rebuild in C5/C8 and J5 keeps those outcomes; `Consultation + goal_sync` qualifies only if it checks the grant's revision and scope when it executes. Retries are split off as G8b (drop) | G8, G8b; §2.3; §4 J5 |
| R3 | 217 pending seeds; 254 sessions with `selection_harness` NULL | **Adopted.** Each seed is carried with its identity, state and receipts, and no turn is provoked to consume it. The harness is resolved from the adapter's effective binding, and a discrepancy is recorded and holds that conversation before its move | G4, G3 |
| R4 | 92 workflows labelled "active" | **Adopted.** Retired for new work. Per affected conversation (OL 40, EK 49, EM 2, C1 1), the pending obligation, the return recipient and what was delivered are carried, or its closure is shown. A late return satisfies the original obligation once | G21; §2.3 |
| R5 | G12: J9 protects more than message receipt | **Adopted.** The drop is conditional: J9's Tribu outcomes run on the effective membership path first, and the callers are checked. Callers read now: configured only on ITACA, with no client connected at read time | G12; §2.3 |
| R6 | G6 checkpoint; G24 open questions | **Adopted.** The checkpoint proof is kept; the empty table goes. Questions measured: 3 asked, 2 answered, and the third belongs to a cancelled turn, so no question obligation is open. History is carried | G6, G24 |
| R7 | Logs, owner socket, latency, participants | **Adopted** as stated: frequencies that cannot be observed stay unknown; latency on a quiet host for M3; one human, with authorship and audience per original | §1.3, §4, G36 |
| R8 | Keep the distinction between "journey passes" and "class exercised" | **Kept** | §4 |
| R9 | G17 and G18 need an explicit primary verdict that matches the totals | **Adopted.** Both are **rebuild** (one admission and adapter contract; one steer rule), and the dropped duplicate paths and per-kind rules are details. Totals are recounted by primary verdict | G17, G18; §2 totals |

## Appendix A. Rows per table and body

Each cell is all-time rows, then rows in 30 d where measurable. "—" means the
table is absent.

| Table | IT | EM | OL | EK | PX | CA | C1 | NO |
|---|---|---|---|---|---|---|---|---|
| `app_instance_lock` | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `app_instance_process` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `arbiter_consultations` | 11 / 11 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `audit_log` | 12387 / 8291 | 78 / 78 | 1894 / 1047 | 2151 / 820 | 48 / 29 | 46 / 26 | 84 / 28 | 43 / 24 |
| `bot_state` | 28301 | 229 | 3089 | 2822 | 107 | 110 | 159 | 123 |
| `claude_continuity_seed_deliveries` | 20 / 20 | 1 / 1 | 3 / 3 | 5 / 5 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `claude_continuity_seeds` | 65 / 65 | 4 / 4 | 61 / 61 | 106 / 106 | 1 / 1 | 1 / 1 | 3 / 3 | 1 / 1 |
| `claude_model_activations` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `claude_native_renewals` | 1 / 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `codex_project_lineage` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `conversation_decisions` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `conversation_entry_generations` | 81 | 4 | 62 | 109 | 1 | 1 | 3 | 1 |
| `conversation_inputs` | 2931 / 1150 | 183 / 183 | 133 / 122 | 365 / 201 | 43 / 5 | 53 / 2 | 57 / 16 | 58 / 25 |
| `conversation_matrix_publication_retention` | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `conversation_matrix_publications` | 3 / 3 | 1 / 1 | 3 / 3 | 1 / 1 | 3 / 3 | 1 / 1 | 3 / 3 | 3 / 3 |
| `conversation_request_order` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `conversation_returns` | 48 / 34 | 4 / 4 | 14 / 14 | 30 / 24 | 1 / 1 | 1 / 1 | 3 / 2 | 1 / 1 |
| `direct_topic_turns` | 1912 / 1201 | 1 / 1 | 936 / 607 | 561 / 256 | 0 | 0 | 0 | 0 |
| `distribution_jobs` | 18 / 18 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `gateway_goals` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `general_deliveries` | 117 / 117 | 3 / 3 | 5 / 5 | 6 / 6 | 3 / 3 | 1 / 1 | 1 / 1 | 1 / 1 |
| `general_quota_refusals` | 4 / 4 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `general_telegram_originals` | 8 / 8 | 0 | 3 / 3 | 4 / 4 | 0 | 0 | 0 | 0 |
| `goal_control_attempt_receipts` | 296 / 80 | 0 | 3 / 3 | 3 / 2 | 0 | 0 | 0 | 0 |
| `goal_delegations` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `goal_failure_observations` | 164 / 67 | 2 / 2 | 40 / 22 | 20 / 13 | 0 | 0 | 6 / 6 | 9 / 7 |
| `goal_recovery_alert_outbox` | 65 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `goal_retries` | 10 / 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `handoff_messages` | 72782 / 29357 | 0 | 5334 / 2908 | 4589 / 1834 | 0 | 0 | 0 | 0 |
| `human_interaction_messages` | 104 | 0 | 57 | 32 | 0 | 0 | 0 | 0 |
| `human_interactions` | 242 / 83 | 14 / 14 | 87 / 40 | 128 / 34 | 2 / 1 | 1 / 0 | 3 / 0 | 3 / 2 |
| `incoming_updates` | 9342 / 3600 | 0 | 2009 / 807 | 1703 / 545 | 0 | 0 | 0 | 0 |
| `integrator_stream` | 59605 / 41047 | 635 / 635 | 4807 / 3272 | 4503 / 2302 | 159 / 50 | 165 / 30 | 315 / 89 | 182 / 76 |
| `integrator_stream_backfills` | 19 / 19 | 19 / 19 | 19 / 19 | 19 / 19 | 19 / 19 | 19 / 19 | 19 / 19 | 19 / 19 |
| `interaction_artifact_audiences` | 428 | 36 | 660 | 636 | 3 | 4 | 65 | 5 |
| `interaction_artifact_blobs` | 268 | 23 | 566 | 436 | 3 | 3 | 33 | 5 |
| `interaction_artifact_jobs` | 253 | 16 | 287 | 238 | 3 | 4 | 11 | 5 |
| `interaction_artifacts` | 275 / 137 | 24 / 24 | 588 / 497 | 480 / 360 | 3 / 2 | 4 / 0 | 33 / 15 | 5 / 3 |
| `interaction_clarifications` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_creation_receipts` | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 |
| `interaction_creations` | 38 | 3 | 28 | 5 | 0 | 0 | 2 | 0 |
| `interaction_deliveries` | 4450 | 23 | 261 | 252 | 0 | 0 | 20 | 0 |
| `interaction_delivery_parts` | 3041 | 0 | 107 | 117 | 0 | 0 | 0 | 0 |
| `interaction_delivery_requests` | 5188 | 23 | 268 | 267 | 0 | 0 | 20 | 0 |
| `interaction_direct_parents` | 1240 | 0 | 204 | 69 | 0 | 0 | 0 | 0 |
| `interaction_enrollments` | 37 | 3 | 28 | 5 | 0 | 0 | 2 | 0 |
| `interaction_goal_controls` | 306 | 0 | 3 | 4 | 0 | 0 | 0 | 0 |
| `interaction_goal_inputs` | 57 | 0 | 3 | 3 | 0 | 0 | 0 | 0 |
| `interaction_handoff_acknowledgement_audience` | 37 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_handoff_acknowledgements` | 21 / 21 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_handoff_clarifications` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_instructions` | 6910 | 33 | 382 | 381 | 0 | 0 | 29 | 0 |
| `interaction_matrix_inbox` | 124 / 83 | 12 / 12 | 41 / 37 | 36 / 17 | 12 / 8 | 9 / 9 | 10 / 10 | 12 / 10 |
| `interaction_matrix_requests` | 18 / 18 | 0 | 1 / 1 | 0 | 0 | 0 | 0 | 0 |
| `interaction_matrix_results` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_message_bindings` | 4248 | 0 | 108 | 126 | 0 | 0 | 0 | 0 |
| `interaction_native_messages` | 46954 / 21146 | 323 / 323 | 4747 / 3382 | 4238 / 1809 | 85 / 13 | 75 / 6 | 223 / 44 | 107 / 44 |
| `interaction_observer_activity` | 214 | 5 | 56 | 91 | 2 | 2 | 4 | 2 |
| `interaction_observer_attempts` | 234 / 69 | 1 / 1 | 8 / 5 | 20 / 5 | 0 | 0 | 0 | 0 |
| `interaction_observer_cards` | 225 | 1 | 8 | 19 | 0 | 0 | 0 | 0 |
| `interaction_observer_checks` | 224 / 69 | 1 / 1 | 8 / 5 | 19 / 5 | 0 | 0 | 0 | 0 |
| `interaction_request_links` | 7203 | 33 | 388 | 384 | 0 | 0 | 29 | 0 |
| `interaction_requests` | 4904 | 8 | 336 | 244 | 0 | 0 | 4 | 0 |
| `interaction_results` | 4121 / 2704 | 21 / 21 | 245 / 240 | 233 / 132 | 0 | 0 | 18 / 4 | 0 |
| `interaction_session_authors` | 1663 | 4 | 64 | 82 | 0 | 0 | 2 | 0 |
| `interaction_session_requests` | 795 | 0 | 7 | 9 | 0 | 0 | 0 | 0 |
| `interaction_session_withdrawals` | 6263 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_sources` | 6724 / 4828 | 33 / 33 | 379 / 374 | 373 / 240 | 0 | 0 | 29 / 4 | 0 |
| `interaction_voice_inputs` | 12 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_workflows` | 211 | 4 | 50 | 56 | 0 | 0 | 2 | 0 |
| `late_original_packets` | 26 / 26 | 0 | 0 | 2 / 2 | 0 | 0 | 0 | 0 |
| `live_context` | 67 | 2 | 0 | 27 | 1 | 4 | 3 | 8 |
| `mailbox_observations` | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `merge_executions` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `merge_legs` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `merge_operations` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `native_collections` | 9556 / 1185 | 170 / 1 | 1255 / 625 | 1026 / 291 | 53 / 17 | 59 / 16 | 97 / 35 | 68 / 30 |
| `native_input_receipts` | 2599 / 1730 | 0 | 1086 / 710 | 997 / 489 | 0 | 0 | 0 | 0 |
| `native_recovery_baseline` | 3473 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `new_topic_harness` | 0 | 0 | 0 | 1 / 1 | 0 | 0 | 0 | 0 |
| `nexus_bindings` | 4 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `nexus_executions` | 1 / 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `nexus_input_context` | 30 / 20 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `nexus_receipts` | 3 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `nexus_requests` | 3 / 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `original_ingress_order` | 9825 / 3590 | 183 | 1418 / 807 | 1522 / 545 | 43 | 53 | 57 | 58 |
| `original_status_lines` | 102 / 102 | 0 | 0 | 6 / 6 | 0 | 0 | 0 | 0 |
| `original_supervision_status` | 174 / 174 | 0 | 0 | 13 / 13 | 0 | 0 | 0 | 0 |
| `project_checkpoint_deltas` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `project_checkpoint_recovery` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `provider_exhaustion` | 1 / 1 | 0 | 0 | 1 / 1 | 0 | 0 | 0 | 0 |
| `provider_fallbacks` | 4 / 4 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `question_answers` | 4 / 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `question_messages` | 7 / 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `resident_controller_receipts` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `sessions` | 73 / 72 | 4 / 4 | 62 / 62 | 109 / 109 | 1 / 1 | 1 / 1 | 3 / 3 | 1 / 1 |
| `stop_operations` | 4 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `team_task_marks` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `team_tasks` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `telegram_acceptance_reactions` | 132 / 132 | 0 | 4 / 4 | 23 / 23 | 0 | 0 | 0 | 0 |
| `telegram_reaction_lifecycle` | 186 / 186 | 0 | 4 / 4 | 23 / 23 | 0 | 0 | 0 | 0 |
| `telegram_reaction_settlements` | 154 / 154 | 0 | 4 / 4 | 22 / 22 | 0 | 0 | 0 | 0 |
| `telegram_turn_answers` | 255 / 255 | 0 | 8 / 8 | 25 / 25 | 0 | 0 | 0 | 0 |
| `topic_failure_alerts` | 3 / 3 | 0 | 0 | 2 / 2 | 0 | 0 | 0 | 0 |
| `topic_projection_turns` | 9796 / 7213 | 1 / 1 | 1070 / 734 | 792 / 386 | 0 | 0 | 0 | 0 |
| `topic_publication_parts` | 64503 | 0 | 4218 | 3903 | 0 | 0 | 0 | 0 |
| `topic_publications` | 64475 / 3286 | 10 / 10 | 4191 / 45 | 3912 / 74 | 0 | 0 | 0 | 0 |
| `topic_repetition_replies` | 133 / 133 | 0 | 3 / 3 | 18 / 18 | 0 | 0 | 0 | 0 |
| `topic_repetition_trips` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `topic_workspace_migrations` | 67 / 67 | 4 / 4 | 61 / 61 | 108 / 108 | 1 / 1 | 1 / 1 | 3 / 3 | 1 / 1 |
| `tribu_admissions` | 4 / 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `turn_circuit_incidents` | 14 / 14 | 0 | 0 | 1 / 1 | 0 | 0 | 0 | 0 |
| `turn_failure_incidents` | 21 / 21 | 0 | 0 | 4 / 4 | 0 | 0 | 0 | 0 |
| `turn_failure_reasons` | 355 / 354 | 0 | 0 | 39 / 39 | 0 | 0 | 0 | 0 |
| `turn_failure_streaks` | 3 | 0 | 0 | 1 | 0 | 0 | 0 | 0 |
| `turns` | 14025 / 10053 | 173 / 173 | 1667 / 894 | 1353 / 560 | 56 / 20 | 60 / 17 | 98 / 36 | 69 / 31 |
| `users` | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |

## Appendix B. `bot_state` key families

Key segments that are identifiers are folded to `*`.

| Family | IT | EM | OL | EK | PX | CA | C1 | NO |
|---|---|---|---|---|---|---|---|---|
| `execution_root:*` | 12898 | 173 | 1282 | 1105 | 56 | 60 | 98 | 69 |
| `stop_input_epoch:*` | 8007 | 0 | 1448 | 1363 | 0 | 0 | 0 | 0 |
| `workflow_return_local:*` | 5230 | 21 | 119 | 47 | 25 | 23 | 28 | 25 |
| `goal_turn:*` | 915 | 1 | 25 | 28 | 0 | 0 | 2 | 0 |
| `collector_attachment:*` | 812 | 1 | 16 | 26 | 0 | 0 | 2 | 0 |
| `topic_workspace_settled:*` | 3 | 3 | 60 | 105 | 0 | 0 | 0 | 0 |
| `topic_catalog:*:*` | 49 | 0 | 43 | 75 | 0 | 0 | 0 | 0 |
| `session_title_owner:*:*` | 59 | 3 | 50 | 20 | 0 | 0 | 2 | 0 |
| `heartbeat_execution:*` | 16 | 16 | 16 | 16 | 16 | 16 | 16 | 16 |
| `goal_intent:*:*` | 73 | 1 | 11 | 12 | 0 | 0 | 1 | 0 |
| `original_delivery:*` | 76 | 0 | 0 | 4 | 0 | 0 | 0 | 0 |
| `foreground_context_local:*` | 51 | 1 | 0 | 2 | 1 | 2 | 1 | 4 |
| `held_original_notice:*` | 22 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `native_recovery_warned:*` | 4 | 0 | 6 | 3 | 0 | 0 | 0 | 0 |
| `scoped_maintenance:*` | 13 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `stopped_turn:*` | 10 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `matrix-inbox-cursor:*` | 2 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `claude_console_unreleased:*` | 8 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `goal_attribution:*:*` | 7 | 0 | 1 | 0 | 0 | 0 | 0 | 0 |
| `goal_recovery_backend` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `heartbeat_control:*:*` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `heartbeat_producer:*:*` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `heartbeat_production_recovery:*:*` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `heartbeat_resources:*:*` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `original_delivery_activated_at` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `silence_supervision:activated_at` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `telegram_entry_projection` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `stalled_queue_seen:*` | 7 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `claude_goal_condition:*:*` | 6 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction_presentation_gap:*` | 6 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `interaction-companion:*` | 3 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| `delivery_failure_notice:*:not_submitted` | 2 | 0 | 0 | 2 | 0 | 0 | 0 | 0 |
| `active_session:*:*` | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 0 |
| `last_update_id` | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 0 |
| `telegram_identity` | 1 | 0 | 1 | 1 | 0 | 0 | 0 | 0 |
| `delivery_failure_notice:*:accepted` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `delivery_failure_notice:*:possibly_submitted` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `heartbeat_sysops:*:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `heartbeat_window_renewal:*:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `native_writer_hold:*:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `portable_rollout` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `private_projection:*:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `private_projection_superseded_adapter:*:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `private_projection_superseded_input:*:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `stop_admission_epoch:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `tribu_thread:*:*` | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
