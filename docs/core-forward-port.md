# Forward-port ledger: old engine → new core

Status: **living ledger**, from the M0 merge (`251fece2`, #1529,
2026-12-11) until the switch (core-spec §5, M6).

Directive (Nicolás, 2026-12-13): every behaviour change made to the old
engine from the start of the rewrite until the switch must also exist in the
new core: `crates/daimon-core`, its adapters (`adapters/kit`,
`adapters/*-contract`), its modules (`modules/attention`) and its entry
(`crates/daimon-test-entry`, `crates/daimon-engine-flag`); the boundary is
the one of [core-spec](core-spec.md) §4 and A.3.

## How to use it

One row per change to an old-engine path: `src/`, `build.rs`, `identity/`,
`templates/`, the example configurations (`*.toml.example`), and
`adapters/` and `modules/` except the new core's own crates (the `NEW`
list of `scripts/core_boundaries.py`). Changes that touch only the rewrite's
own crates, scripts and docs need no row.

| Status | Means | Last column |
|---|---|---|
| `ported` | The same behaviour now exists in the core, with a test in a core suite | The core PR |
| `issue` | Needs a port that is too large to do with the change; scoped issue open | The issue |
| `covered` | The core already behaves this way (by design or by an earlier change) | — |
| `n/a` | The behaviour has no counterpart in the core (a mechanism it drops, a test-only change, the rewrite's own tooling) | — |

`covered` and `n/a` always say why. When an `issue` is done, its row
becomes `ported` with the core PR.

**Gate.** `scripts/core_forward_port.py` runs on every pull request
(`.github/workflows/core-forward-port.yml`): a PR that changes an
old-engine path fails unless it adds or updates a row here, or carries the
label `no-core-forward-port` with its reason in the PR body. Every row is
checked for its format on every PR and on master. Tests:
`scripts/test_core_forward_port.py`.

## Ledger

Inventory of 2026-12-13 (`251fece2..43682a42`): 25 changes to the old
engine; 18 covered or not applicable, 7 needing a port (2 ported, 5 with an
issue). Rows from #1560 on are added by each change's own PR (gate).

| Commit | PR | Old-engine change | Status | Core coverage / reason | Core PR / issue |
|---|---|---|---|---|---|
| `7152f4f7` | #1531 | Goals coordinate on their own: arbiter consults from goal turns; native goal re-arm under a Gateway turn; Claude console launched through a private script | ported | Consults from a goal turn: the core's controller already accepts `consult` from a continuation turn (only an originals turn needs an original; `engine/control.rs`). Re-arm: the core runs every native continuation as its own continuation turn, checked against the goal revision (A.3), so a goal is never paused for want of a turn. Console script: ported, `adapters/claude-contract/src/console.rs` writes the launch command to a 0700 script and tmux runs `/bin/sh <script>`; test `the_console_launches_through_a_private_script` | #1560 |
| `fe197af6` | #1532 | A turn's download cleanup no longer deletes retained originals | covered | The core and its adapters never delete an original's attachments; originals are immutable (A.3) and no turn cleanup touches them | |
| `30fc1020` | #1534 | rusqlite 0.44, serde_json 1.0.157 (RustSec advisories) | covered | One `Cargo.lock` for the workspace: the core crates build with the same patched versions | |
| `c08d5778` | #1530 | `continuity` export, verify and restore of the old store (M1) | n/a | The rewrite's own tooling (read-only on the old store); it carries old state to the core and changes no old-engine behaviour | |
| `b04a4e49` | #1538 | Long Telegram voice clips reach Claude topics as the original file | issue | The new entry takes no Telegram media yet (voice only as a ready transcript, no attachments); the rule goes with that ingress | #1554 |
| `99d3d06e` | #1535 | Engine flag on every old-engine entry point (M4) | covered | The rewrite's own change, made on both engines in the same PR (`daimon-engine-flag`, the test entry, the flip journeys) | |
| `8dd5ec5f` | #1540 | Test that the Claude console launches through a private script | n/a | Test-only for #1531's old worker; the core's port has its own test (row #1531) | |
| `9b8e0674` | #1542 | Heartbeat: an incident set already reviewed is not offered again | n/a | The core has no report-file producer; attention offers are deduplicated by producer key for the conversation's life (`modules/attention`, the core's dedup map), so a set keyed by its revision is never offered twice. (The old engine re-offers after 24 h; the core does not.) | |
| `e8785513` | #1541 | Matrix `--members` read in the host's closed form | n/a | Neither the core nor the new entry reads Matrix membership; a Matrix module built for the core must send the closed selection `{being_ref, embodiment_id}` | |
| `aee87bd7` | #1539 | M5 findings: flag inert without owners or opt-in, no internal answer to a person, deferred stays open, old-engine times | covered | The rewrite's own change, made on both engines in the same PR (tests in `crates/daimon-core/tests/m5_findings.rs` and the bridge) | |
| `ef13ff40` | #1544 | Global Stop as a bounded transaction, still switched off | n/a | Global Stop is a mechanism the core does not keep (§1, F1, F4): stop is per conversation, with no admission epoch. The old route stays off (`GLOBAL_STOP_ENABLED = false`), so production behaviour did not change | |
| `da35a5cf` | #1543 | Creation: a steered original with its steer receipt is a valid creation original; a Claude receipt lasts as long as its native session | issue | The core has no create-from-an-original route yet (M0 G22); the rule goes with it | #1556 |
| `fc570fde` | #1546 | Muse topics: 3D model tool, pictures, file delivery | issue | The ACP adapter registers only the `daimon` MCP server, sends no image parts, and the core has no turn output files; pictures also need the media ingress | #1555, #1554 |
| `17536709` | #1547 | Antigravity histories stay loadable past an oversized tool call | covered | The kit reads native frames with no size bound (`adapters/kit/src/child.rs`), so a replayed oversized `tool_call` never fails `session/load`; the ACP adapter counts `tool_call` frames as work and keeps none of their content | |
| `e22ae008` | #1549 | Circuit probe wait doubles with each failed probe, up to an hour | ported | `retained_unsent`: the wait after a refusal before work doubles with each refusal of the same original (`retry_backoff_ms`, at most `retry_backoff_max_ms` = 1 h), never abandoned; counted from the original's attempts, so it survives a restart. Tests in `crates/daimon-core/tests/forward_port.rs` | #1560 |
| `72155e7f` | #1550 | A goal round's handoffs and results keep the host access of its goal | covered | The core has no per-original host-access gate: a continuation turn may consult (`engine/control.rs`), the consultation carries the conversation's authority, and its return comes back to the owner as an original; the ACP adapter does not refuse routed work for want of a paired original | |
| `6fa40236` | #1551 | Claude console: clear a stale composer draft before pasting a packet | issue | `adapters/claude-contract` pastes without checking the composer; needs the same screen rule and a console-fixture test | #1566 |
| `e3f3d43a` | #1552 | Claude console: PermissionRequest hook in every console's settings | issue | The contract's console settings carry only SessionStart, UserPromptSubmit and Stop hooks; the bridge must answer the modal with the same rule | #1566 |
| `8c0a990b` | #1557 | Console profile error names missing and unknown keys (docs on topic rename and body identity) | n/a | Error wording of the old worker's console profile file; the contract adapter has no such file (its configuration is explicit arguments, F16) | |
| `aade4511` | #1559 | Session titles follow observed Telegram topic names | n/a | Titles and the topic catalog are the Telegram transport's projection, not core state (§4: transports are ingress plus projections); the core keeps no session title | |
| `0ca42451` | #1548 | The header names the harness that serves a conversation | covered | The core's observation names a conversation's harness from its current session (`ConversationView.harness`), never from another harness's settings | |
| `e1b3561d` | #1562 | A seat-proxied Claude worker can create empty topics | n/a | A profile check of the old creation route (`create.empty_profile_harnesses`); the core has no creation route yet (#1556) and its adapters take credentials from explicit configuration | |
| `1824ae15` | #1565 | Heartbeat lane health, liveness invariants with Alerts incidents, self-renewing observation window, lane recovery with back-off, owner `rebind-inbox` for a moved mailbox, bounded native_busy for Messaging | issue | The core's attention module has no lane liveness invariant, alert or inbox-owner move yet | #1569 |
| `df06d3b4` | #1563 | session_request results return to a Claude-served general as a turn | covered | In the core a consultation's return is an original of the consulting conversation, queued and run like any other whatever its harness (F2; `engine/control.rs` `queue_return`) | |
| `958f3f6e` | #1558 | A new topic's default harness is replaced by an available one when the default is quota-exhausted | n/a | The core never takes a harness from a default or chooses another provider on quota (A.3, F3, F9): a conversation's harness changes only by an explicit attributed `select_harness`, and quota is a `refused_before_work` kept on its session | |
| `43682a42` | #1564 | A portable conversation page bounds per-topic goal evidence (Claude general with many enrolled topics) | n/a | The core's controller has no multi-topic conversation page (its operations are goal get/set/clear and consult on the session's own conversation, A.3); the bound belongs to the old controller's read | |
| `9985505d` | #1578 | A cross-session result's receiver applies the ledger's one decision per event: a withdrawal or epoch change its store knows reaches the ledger first; withdrawn first, the return is suppressed with the new core's receipt (`suppressed:request withdrawn`); admitted first, the return is created even if a stop followed and runs once the stop has released (the request itself stays withdrawn; target and author checks kept), also in R3's import; its local transaction no longer re-decides | ported | Same PR, on the shared ledger both receivers use: `FlagStore::admit_effect` orders the first admission against the withdrawal in one transaction (`obligation_log`); the test entry's receiver creates the original once admitted, held by the stop until resume. Tests in `crates/daimon-engine-flag/tests/crosscheck.rs` (`an_admission_before_the_withdrawal_is_not_suppressed_by_it`, `a_withdrawal_before_the_first_admission_suppresses_the_effect`, `the_order_of_admission_and_withdrawal_survives_a_reopen`) and both engines in `tests/core_journeys/j_flip_old.py` (`admission_won_then_stop`: progress, unconfirmed final and completion, on each engine and after R3) | #1578 |
| `eb1a9363` | #1576 | Old-engine routes that mutate one conversation (the live controller, four owner-socket commands, retained-return delivery) hold a direct admission (`try_direct` + RAII guard) for the whole operation; retained returns are paged by rowid so returns of conversations not served here never starve others, and each carries its stable id (dedup) to the worker: retained → handing → queued (channel) → submitting (durable, before the native write) → submitted; back to retained when known unsent (channel handed back, dropped for Stop or a new epoch, proven unsubmitted, or only in the channel at a restart), uncertain when it failed or crashed past submission; the worker takes the direct admission again before the submission point and holds it until the local turn is recorded (a handover that reached rest while the return was in the channel keeps it retained); a return to a portable topic goes through the topic's attributed route as one local input (`flag-return:<dedup>`), and a permanent route refusal is kept as `refused` with its cause until the route changes (phase and cause in one transaction); a recoverable web-journal failure holds its conversation's later items | covered | The new core's entry already does this: `crates/daimon-test-entry` routes hold `try_direct` under the RAII `Release` guard (`main.rs` `admitted`/`Release`), its journal is applied by `flag.rs` `apply_in_order`, whose `apply` returns a bool so no branch can skip `waiting`, and a return there is an original in the core's store, admitted and queued under the core's single lock with no worker channel in between; its exposure is the core's own turn receipts (submitted/uncertain), and the core selects queued originals per conversation, so other conversations cannot starve it; the core admits and submits under its one lock (no channel between admission and submission), and a return is an original of the conversation that its own adapter route serves, whatever the harness | |
| `34c58d7b` | #1580 | R3 `continuity import`: a withdrawal it decides is an intent in the engine-flag ledger before the store commits and the ledger's withdrawal after it; an answer that left an instruction open (uncertain) still binds its history turn, after checking the instruction's id and author; a module return's producer, id, phase and receipts kept in `engine_flag_return_meta` | covered | The rewrite's own R2/R3 seam, changed on both sides in this PR: the new core's stop writes the same intent first and settles both sides (`daimon-test-entry` `stop_conversation`, `settle_stops`; `j_flip_old.py` "Crosscheck 6"), and the bridge carries the producer, phase and author (`crates/daimon-continuity-bridge/tests/bridge.rs`) | |
| `34c58d7b` | #1580 | Stop: an operation scoped to one topic (written by R3 for a topic stopped on the new core) fences that topic alone; a retained return, a carried instruction or a carried cross-session return waits while its topic is fenced and runs once the stop is lifted (a deferred dispatch stays held and is tried again); a cross-engine result is not decided while a stop of its requester settles (`EffectAdmission::Settling`, the event stays pending) | covered | The core's stop is already per conversation (`Conversation.stop`, C8, J7): nothing of a stopped conversation is handed to its harness until the human resumes it, queued originals and returns included (`j05_j07_goals_stop.py`; the 7a/7d bridge and `j_flip_old.py` tests) | |

Not listed (the rewrite's own crates, scripts and docs only): #1533 (M2),
#1536 (M3), #1537 (M5 test move), #1545 (M5 re-run). Also not listed: #1553
(`deploy/` only: the release tool repoints idle consoles' adapter links; no
engine path).
