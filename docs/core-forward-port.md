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
| `4f99f308` | #1627 | Keep the Claude-served general's logical anchor valid for an onward handoff and known-unsent recovery | issue | Carry the exact direct-parent, owner and current-generation validation across the new core's coordination boundary without broadening delegation | #1626 |
| `50b9e821` | #1618 | Times shown to people in Argentina time (UTC-3), hosts keep UTC; the shared conversation style says so | issue | The core has no human-facing time texts or standing-identity serving yet; they adopt people's time and the shared style when ported | #1619 |
| `0d1ec689` | #1606 | Reconcile retired Claude writers before owned handoffs and stop a subagent's repeated unchanged polls | issue | Qualify these proof and hook boundaries on the new engine before cutover | #1607 |
| `e8cf8bc4` | #1622 | Reconcile an unconfirmed Claude handoff from its exact native input or terminal receipt; retry only before Enter | issue | Carry the verified input/reply split, the pre-submit-only retry, and honest outcome notices to the new engine | #1607 |
| `7152f4f7` | #1531 | Goals coordinate on their own: arbiter consults from goal turns; native goal re-arm under a Gateway turn; Claude console launched through a private script | ported | Consults from a goal turn: the core's controller already accepts `consult` from a continuation turn (only an originals turn needs an original; `engine/control.rs`). Re-arm: the core runs every native continuation as its own continuation turn, checked against the goal revision (A.3), so a goal is never paused for want of a turn. Console script: ported, `adapters/claude-contract/src/console.rs` writes the launch command to a 0700 script and tmux runs `/bin/sh <script>`; test `the_console_launches_through_a_private_script` | #1560 |
| `fe197af6` | #1532 | A turn's download cleanup no longer deletes retained originals | covered | The core and its adapters never delete an original's attachments; originals are immutable (A.3) and no turn cleanup touches them | |
| `949450ed` | #1623 | Run the Poll hook without a human waiting and enforce a per-subagent budget across interleaved evaluations | issue | Qualify the always-on direct-console matcher and bounded per-agent window in the new Claude adapter | #1607 |
| `30fc1020` | #1534 | rusqlite 0.44, serde_json 1.0.157 (RustSec advisories) | covered | One `Cargo.lock` for the workspace: the core crates build with the same patched versions | |
| `116b032d` | #1624 | Keep a Claude console goal paused across attributed handoffs; defer native re-arm with active background tasks | issue | Qualify native pause/rearm ordering and the independent background-work interlock in the new goal/adapter boundary | #1607 |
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
| `4fb1d048` | #1604 | An invalid standing identity file no longer refuses every turn: turns get the last valid revision (`<file>.last-valid`), one Alerts incident and one general notice per invalid revision (resolved when valid), `--identity-check`/`--identity-write` validate writes, cap 16 KiB | issue | The core reads the standing identity back as an `open` precondition (core-spec F11) and has no last-valid fallback, incident or writer yet; the rules go with that readback | #1605 |
| `47bd5d5c` | #1379 | The Claude-served general's human originals carry the client surface line again (`From: Telegram` / `From: DaimonApp web …`): its portable turn and steer use `portable_prompt()`, a transcription gets the line after its header, and a Telegram original of the general records the Telegram surface | issue | The new entry takes no client surface yet; the line goes with its ingress | #1611 |
| `c236e0c9` | #1612 | Plain Telegram text originals of the Claude-served general (the submit-human route) record the Telegram surface, so they carry `From: Telegram` too | issue | Same as the surface line itself: the new entry takes no client surface yet | #1611 |
| `31439b1b` | #1583 | Reviewed Codex identity-first appendices for codex-0.177.4 (`gpt-6.2-sol`, `gpt-6.3-astra`) | n/a | Data for the old engine's base-instruction replacement (`baseInstructions` from `adapters/codex/identity-first/`); the core's Codex contract adapter has no identity-first appendix or base-instruction replacement | |
| `2e1e777f` | #1597 | The preventive Cluster SysOps pass runs from its own daily user timer; a leftover `heartbeat_preventive_sysops` key parses and is reported as ignored (its Heartbeat Reports dispatch never reached master) | n/a | The core has no Heartbeat Reports producer and starts no host job: the preventive pass is a host systemd timer outside both engines, and the core's configuration has no such key | |
| `27b48bec` | #1616 | Claude consoles and SDK turns deny Claude Code's claude.ai Artifact tools (`Artifact`, `ArtifactData`, `ArtifactComments`, `ArtifactCheck`): console settings add them to `permissions.deny`, SDK turns pass them as `disallowedTools`; daimons publish from their own home | issue | `adapters/claude-contract` console settings carry no permission deny list; the same deny goes with the console-settings port | #1566 |
| `af7b8fa4` | #1599 | Model families (`openai:sol`, ...) and older lineage pins resolve from the model registry at turn start; an unknown family refuses before submission | issue | The core's contract adapters pass the selected model through unchanged; they need the same registry resolution and a core-suite test | #1613 |
| `efc80046` | #1621 | Antigravity ACP resolves lazy `call_mcp_tool` permissions onto canonical MCP allowlists and controller grants (`interaction_controller`, `session_goal`), and supports per-body validated `matrixMessaging` (`matrix_chat` stdio MCP) | issue | `adapters/acp-contract` auto-allows `allow_once` (so lazy `daimon` calls are not blocked by a grant map), but registers only the `daimon` MCP server and has no per-body `matrix_chat` registration or lazy `call_mcp_tool` allowlist check yet | #1620 |
| `da960ff5` | #1603 | Telegram: a message for another topic of a private chat waits while a live `sendMessageDraft` preview shows in another topic (until that topic's own message or the 30 s expiry, the draft not renewed meanwhile); a draft for another topic is refused while one is live (#1600: a #Refactor reply shown in #Perillas) | issue | The new entry streams drafts per turn with no per-chat cross-topic rule; needs the same gate in its projection loop, and a shared one while the entry and the old gateway both draft into one chat | #1601 |
| `de138c9d` | #1582 | The old engine answers a consultation from the new core (retained under `obligation:<id>`) with one ledger event carrying the consulted side's answer as authored (`answer`, #1575); `[engine_flag] cross_engine` (off by default) refuses session requests to a topic the new engine owns before admission and refuses consultations from it; a human route into such a topic is cancelled before it is journaled; a journaled Telegram update carries the operation this engine recognized (`x_control`) | covered | The old engine's side of the production entry: the core side (consultations as ledger obligations, refusals at ingress, the same switch) is in the same PR, `crates/daimon-entry`, tested by `tests/core_journeys/j_rewrite_entry.py` in both modes | |
| `806104d0` | #1661 | Claude consoles: when a refused message was recorded without any text (Claude Code 2.1.346 drops text beside tool calls, #1662), the human-waiting guard keeps the steer held and asks for the answer in a message with no tool call; the subagent Poll limit counts only waits, not authenticated settled script results or task notifications | n/a | Console hooks are a mechanism of the Claude Code console; the new core drives Claude through the Agent SDK with no console transcript or PreToolUse guard | — |
| `97b6ef93` | #1663 | A Claude loop-guard stop (PostToolUse `continue:false`, spooled `tool_loop_stop`) closes the running turn as an interrupt that keeps the native session resumable, with a topic notice; a failed turn whose original is still `accepted` no longer shadows the scope's last completed turn in `routed_claude_continuations`; `topic_native_session_unavailable` opens the general-conversation episode at the second failure | issue | The core's Claude contract adapter has no loop-guard terminal, and its continuation selection and failure episodes need the same rules with a core-suite test | #1665 |
| `96d94282` | #1664 | Claude quota moves are proven against the scope persisted by the last completed pooled turn (`session_scopes`, bound to slot and transition, not the binary), falling back to the latest `console_handoffs` row; a move refused by a busy console alerts after 15 min (`move_blocks`, `blocked` breaker alert) | issue | The core's account pooling has no persisted turn scope or bounded-busy alert; needs the same proof and alert with a core-suite test | #1666 |

Not listed (the rewrite's own crates, scripts and docs only): #1533 (M2),
#1536 (M3), #1537 (M5 test move), #1545 (M5 re-run). Also not listed: #1553
(`deploy/` only: the release tool repoints idle consoles' adapter links; no
engine path).
