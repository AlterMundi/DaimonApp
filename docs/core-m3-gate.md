# Core rewrite M3: adapters in use

Status: **M3 gate green locally on ITACA and in CI at `55ea03dd` (run
48789424122; job `core` green on the first attempt, the old-engine flake in
`semantic_routing_io.py` green on rerun), 2026-12-11; awaiting adversarial
review (§7.11).** Milestone M3 of
[core-spec](core-spec.md) §5 and §2.1. Built on M2 (PR #1533, `feat/m2-core`; round 2 at `df475c7e` merged in). Nothing is wired into production
([ADR 0001](adr/0001-core-beside-the-old-engine.md)); the old engine is
unchanged.

## What M3 adds

| Part | Where | Notes |
|---|---|---|
| Adapter kit (shared) | [`adapters/kit`](../adapters/kit) | Contract loop, two-phase submit, steer echoes, journal and late evidence, MCP controller helper and hook helper over a bridge socket, the stop hook that asks the core before each continuation, the brake ([ADR 0009](adr/0009-production-adapters.md)) |
| Claude adapter, modes `sdk` and `console` | [`adapters/claude-contract`](../adapters/claude-contract) | `sdk`: stream-JSON with control callbacks; `console`: the interactive console in its own tmux server, command hooks, transcript, `external_writer` |
| Codex adapter | [`adapters/codex-contract`](../adapters/codex-contract) | `codex app-server` per session; the core's goal mirrored into the thread's native goal held paused, continuations asked of the core at idle and started by the adapter |
| ACP-family adapter | [`adapters/acp-contract`](../adapters/acp-contract) | Profiles `qwen`, `goose`, `antigravity`, `muse`, `minimax` (MiniMax steers) |
| Native fixture harnesses | [`tests/native_fixtures`](../tests/native_fixtures) | Fake Claude Code (stream-JSON and console), Codex app-server and ACP agent acting out the suite's `[fixture:...]` directives in each native protocol |
| Routes, R4 runner, M3 journeys, new-engine soak | [`tests/core_routes`](../tests/core_routes) | `routes.py`, `conformance.py`, `journeys.py`, `soak.py` |
| Test entry | [`crates/daimon-test-entry`](../crates/daimon-test-entry) | Adapter per harness with arguments, placeholders, workspaces created, `relocate` and `select_harness` controls, drafts as projections |
| Attention module | [`modules/attention`](../modules/attention) | Heartbeat, alerts, inbox and mailbox returns as module originals; never queued twice, never piled, never stuck (J6) |
| Core fixes found by the adapters | [`m3_findings.rs`](../crates/daimon-core/tests/m3_findings.rs) | See below; contract 1.1 |

## The M3 gate (§2.1)

### Conformance suite per adapter and declared profile (A.4, R4)

`python3 -B tests/core_routes/conformance.py target/debug --jobs 1`, final run:

| Route | Adapter, profile | Passed | Failed | Skipped (capability not declared) |
|---|---|---:|---:|---:|
| `claude-sdk` | claude, `sdk` | 26 | 0 | 1 (`external_writer`) |
| `claude-console` | claude, `console` | 27 | 0 | 0 |
| `codex` | codex, `app-server` | 26 | 0 | 1 (`external_writer`) |
| `acp-qwen` | acp, `qwen` | 18 | 0 | 9 |
| `acp-goose` | acp, `goose` | 18 | 0 | 9 |
| `acp-antigravity` | acp, `antigravity` | 18 | 0 | 9 |
| `acp-muse` | acp, `muse` | 18 | 0 | 9 |
| `acp-minimax` | acp, `minimax` | 21 | 0 | 6 |

After the merge of M2 round 2 the suite has 27 cases (the new one: a worker
serving as another identity leaves originals queued). Codex now declares a
native goal, so the five goal cases run on it too.

The reference adapter still passes all 26 cases under its nine profiles.
Two earlier full runs each showed one failure, in `claude-console`
`uncertain_on_missing_outcome`: the console fixture read a pasted line feed
as a carriage return, so its one-time directive fired twice; fixed in the
fixture, then green.

The goal cases (`goal_continues_when_allowed_then_brakes`,
`hold_suppresses_continuation`, `stale_or_paused_goal_never_continues`,
`pending_human_original_goes_first`, `goal_pause_correction_restart_sequence`)
pass on both Claude modes and on Codex: the real stop-hook form of J5/J7
(Claude), and the idle point where Codex's held goal runner would continue
(Codex), with the adapter asking the core before every continuation.

### Journeys on the real adapters

`python3 -B tests/core_routes/journeys.py target/debug`: 77 of 77 pass.

| Journey | Routes | What is asserted (engine-neutral) |
|---|---|---|
| J4, consultation both ways | `claude-sdk` ↔ `codex`, `claude-console` ↔ `codex` | one answer at the promised place, covering the correction and the consulted side's return; the consulted side answers once; the harness received the correction once |
| J5 on Codex | `codex` | the model resumes its native goal behind the adapter's back while the core's goal is paused: the runner's own turn is interrupted at once, the pause holds, no continuation runs |
| J6 | every route | heartbeats settle on schedule; an inbox item offered twice is queued once; an alert whose outcome is lost is dismissed by the module, never sent again, and heartbeats go on |
| J8 | every route (relocate, then a harness change to Codex, or to Claude from Codex) | the conversation keeps its relocated workspace, the new native session works there and receives the continuity seed |
| J9 | every route | a turn completes while the identity host is silent; a refused binding stops new work |
| J10 | every route | the harness receives the standing identity (system-prompt rank for Claude and Codex, first prompt for ACP); the core records the attestation |
| J11 | every route | a Telegram and a web original in one conversation are each answered on their own surface and place |
| J12 | every route | quota refused before work: retained, the human told, same harness and session, served after; quota after work: reconciliation, never re-entered |
| J13 | every route | a burst of originals: every reply visible while drafts and reactions use the projection share |
| J14 | every route | an outcome that never comes: uncertain, other topics keep being served, resolved and served |
| J15 | every route | a helper the harness launches with a stripped environment reaches its service with the placeholder from `open` |

J5, J7 and J16 run against every adapter as suite cases (above) and,
unchanged, through the reference adapter (`tests/core_journeys`, all pass).
**J6 runs against the new core** through the attention module
(`modules/attention`): seven cases through the reference
(`tests/core_journeys/j06_attention.py`: heartbeat on schedule and never
piled; alert, inbox and mailbox settled once with duplicates not queued; a
human original first; a return in flight across a restart, not replayed;
`retained_unsent` then settled, never relabeled (F10); a lost return
dismissed by the module, never stuck; a stop holds heartbeats without piling
them while other conversations go on (F1)), and one case per production
route (above). The M4 branch routes the old engine's heartbeat and alert
producers; on the new engine they call `daimon_attention::offer`.

### Parity soak on each route (new engine) against the old engine's baseline

Both measured on ITACA (16 CPUs), the same day, one after the other, with
`--interval 20` (human-paced) for 15 minutes of steady traffic.

- Old engine: `scripts/parity_soak.py target/release/telecodex --hours 0.25`
  (binary sha256 `5b383fe2…`, built from this branch; load average 1.7-2.9).
  917 s, 172 originals, every invariant 0, faults `worker_crash`,
  `gateway_restart`, `telegram_restart`, `acp_reconnect` held, canary as
  expected.
- New engine: `tests/core_routes/soak.py target/debug --minutes 15` (load
  average 2.7-4.3). 1,065 s, 377 originals over eight routes, every invariant
  0 (steady and with faults), all eight faults held and each fault's topic
  served again: `worker_crash`, `gateway_restart`, `telegram_restart`,
  `acp_reconnect`, `quota_refusal`, `expired_permits`, `deploy_rollback`,
  `lost_outcome`. The two originals of `worker_crash` and `lost_outcome`
  ended uncertain with a resolve notice, were never replayed, and were
  resolved by the human before the topic served again (C4).

Rerun after the M2 round-2 merge, the Codex goal gate and the attention
module (load 2.1-2.9): 377 originals, every invariant 0, all eight faults
held, each fault's topic served again (report kept beside the receipt). The
first run's figures are in brackets.

Added first-text p95, warm (ms):

| Route | Old engine (baseline) | Gate: baseline + 250 | New engine | |
|---|---:|---:|---:|---|
| `claude-sdk` | 620.4 | 870.4 | 72.0 (75.4) | within |
| `claude-console` | 1.0 | 251.0 | 57.6 (74.3) | within |
| `codex` | 11.3 | 261.3 | 65.0 (80.6) | within |
| `acp-qwen` | 17.9 | 267.9 | 59.7 (73.9) | within |
| `acp-goose` (canary) | — (old: canary only; acp-qwen used) | 267.9 | 57.5 (71.1) | within |
| `acp-antigravity` | — (acp-qwen used) | 267.9 | 69.5 (60.6) | within |
| `acp-muse` | — (acp-qwen used) | 267.9 | 55.8 (63.0) | within |
| `acp-minimax` | — (acp-qwen used) | 267.9 | 55.8 (62.1) | within |

Caveats, so the numbers are read for what they are:

- The surfaces differ. The old engine paces Telegram at 1 s per private
  chat and debounces drafts; the test entry's writer allows 20 writes per
  second with drafts as projections (at most 5). The new numbers measure the
  core and adapters, not the production surface module, which is M4 work.
- The new soak takes the direct native baseline as zero (conservative; the
  old soak measured 0.1-0.2 ms p95). The new engine runs as a debug build,
  the old as release.
- New-engine fixtures emit their first text as a draft (Claude SDK, Codex),
  the console's first transcript entry, or the ACP agent's first message
  chunk; each fixture timestamps that moment itself.

### Live checks against the real harnesses on ITACA

Through the test entry and the new core, isolated state, nothing wired:

| Harness | Version | Result |
|---|---|---|
| Claude Code, `sdk` (model haiku) | 2.1.332 | a turn answered; a steer during a tool call incorporated (`steer`/`incorporated`, the answer covers it); with a goal set, the Stop hook asked the core three times, three continuations ran, and the adapter's brake completed the goal |
| Claude Code, `console` (model haiku, tmux) | 2.1.332-2.1.345 | the same three checks pass after three fixes found live: start-up confirmations (folder trust, bypass mode) are accepted unattended; the answer is taken from the Stop hook's `last_assistant_message` when the transcript lags; a thinking-only entry no longer ends a turn |
| Codex app-server | 0.167.0 | a turn answered; a steer incorporated; with a goal set, the core's goal was mirrored natively as `paused`, the adapter asked the core at each idle, three continuations ran (all five native turns started by the adapter, none by Codex's runner), and the brake cleared the goal natively too |
| Antigravity `agy acp` | 1.5.25 | opened, probed, a turn answered |
| MiniMax Code `mcode acp` | 0.8.0 | opened, probed; the provider refused the prompt ("insufficient balance (1008)"), reported as `refused_before_work` (quota) |
| Qwen Code (the production runtime `qwen-native-0.28.7`, model `qwen4-max`, the production profile's token-plan key read from its file with `--env-file`, a scratch HOME) | 0.28.7 | opened, probed; the provider refused the prompt: `403 Access to model denied. Please make sure you are eligible for using the model.` The same refusal came with the default configuration, so it is the account's model access, not the adapter. Reported as `refused_before_work` (unavailable) after a fix: it was uncertain, because Qwen sends empty message chunks before failing |
| Muse `muse acp` | 1.4.28 | opened, probed, a turn answered |
| Goose `goose-acp` (the qualified 1.60.2 build kept on ITACA, no install needed; provider `claude-code`, model haiku) | 1.60.2 | opened, probed, a turn answered |

### Sizes (A.5, informative)

`scripts/size_budget.py`:

| Part | Lines | Budget |
|---|---:|---:|
| Core | 4,857 | 10,000 |
| Adapter: reference | 1,055 | 1,500 |
| Adapter kit (shared) | 1,739 | 2,000 (raised, see below) |
| Adapter: claude (two modes) | 952 | 1,500 |
| Adapter: codex | 506 | 1,500 |
| Adapter: acp family (five agents) | 395 | 1,500 |
| Production adapters together (kit included) | 3,592 | 4,500 |
| Module: attention | 141 | 3,000 |

**Budget change for the kit (1,500 to 2,000), with a ceiling for the set.**
A.5 budgets each adapter at about 1,500 lines. The kit is the part of the
three production adapters that would otherwise be written three times (the
contract loop, two-phase submit, steering, the journal and late evidence,
the stop hook and brake, the bridge, the MCP and hook helpers); §7.2 forbids
that duplication. Trimming it below 1,500 would move code back into the
adapters, not remove it. So the kit gets its own line of 2,000, and the kit
with the three adapters gets a ceiling of 4,500 (three adapters' budgets);
they are at 3,592. Against today: Claude 16,500, Codex 9,600, ACP 4,400,
Muse 1,300 and Antigravity 600, about 32,400 lines.

## Core and contract changes found by the adapters

Each has a regression test in `crates/daimon-core/tests/m3_findings.rs` that
fails without the fix:

1. **F14**: a consultation that returned before the turn that opened it
   ended let that turn's text ("consulting...") answer the human original, and
   the return answered it again. The original now waits while its
   consultation's return is unanswered.
2. **F14/J16** (superseded): M3 first held a correction that arrived while
   the consulting turn ran until the return. M2 round 2 decided the other
   way ([ADR 0007](adr/0007-only-the-consulted-obligation-waits.md): only the
   consulted obligation waits), so that change was dropped in the merge of
   `feat/m2-core` at `df475c7e`; the suite's M2 consultation case passes
   on every route.
3. **F8**: `relocate_failed` for an older relocation cancelled a newer one.
   Contract 1.1 adds the refused `workspace` (optional, compatible); the core
   ignores a failure that does not name the pending relocation.
4. **F11 / J2 `expired_permits`**: a refused identity binding fenced the
   sessions for good; a renewed binding now lifts the fence and the kept
   originals are served.

The conformance suite changed in two places, both recorded in R4: it takes
adapter arguments and runs in real workspace directories, and its quota case
accepts a refusal the harness proves before any work after the prompt was
written (the core records that attempt as declined) beside the reference's
refusal at prepare.

## Gaps and limits

- Audience-limited parts (`private=HUMAN`) are produced only by the
  reference; real harnesses have no audience marker.
- The console route needs tmux; the fixture console is a raw-terminal
  program, not Claude Code's TUI. The live console checks above are the
  evidence for the real TUI.
- Qwen's real prompt is refused by the provider for this account's model
  access (403), with the production profile; a Qwen turn needs that access.
- Goose was checked with the qualified build in /srv, not a release on PATH;
  ITACA's configured Goose slot is the deploy canary.
- Accepting the console's folder-trust dialog trusts the enclosing
  repository, as the dialog says (on ITACA, `/tmp` is a repository).
- Adversarial review (§7.11) of the kit, the adapters, the attention module
  and the core fixes.
