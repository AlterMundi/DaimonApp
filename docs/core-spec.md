# DaimonGateway core specification

Status: proposal, step 1 of the core refactor; direction approved by the
designated reviewer with conditions, which are folded in (§3, §4, §5, §6, §7.2,
§8). No code changes with this
document. It defines the small, harness-agnostic core that Gateway should
converge on, the interfaces that every other feature uses on top of it, and
the strangler migration that gets there without changing external behaviour.
Approval of this specification precedes any implementation step.

Evidence base: DaimonApp `origin/master` at `cbf58164` (2026-12-08), the
incidents and pull requests of 2026-12-08, and the existing contracts in
[human original delivery](human-original-delivery.md),
[parity soak](parity-soak.md), the
[Claude worker protocol](../adapters/claude/README.md) and the
[harness capability inventory](../adapters/acp/gateway-coverage.md).
"Observed" means read in code, logs or a merged/open pull request; "inferred"
is marked as such.

## 1. Why: what the code is today

### 1.1 Size by area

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

### 1.2 Structural facts behind the size

1. **Two execution paths.** `Harness::is_portable()` is `!Codex`
   (`src/execution.rs`). Codex runs in process (`src/codex.rs`, app-server over
   WebSocket); every other harness is a "portable" worker process speaking a
   JSONL protocol. Most features exist twice: a Codex branch and a portable
   branch (`store/routed_portable.rs` alone is 8,600 lines).
2. **The session is Codex-shaped.** `sessions.codex_thread_id` appears 424
   times in 67 files, including heartbeat ownership checks
   (`store/heartbeat/executions.rs`, `delegation.rs`, `app/heartbeat.rs`:
   "no heartbeat if `codex_thread_id` is none") and the
   `crate::codex::NativeInferenceAllowance` type used by heartbeat executions.
3. **Harness branching everywhere.** About 350 occurrences of `Harness::<Variant>`
   in `src/` (`grep -o`, tests included); seven variants (Codex, Claude, Antigravity, Goose, Muse, Qwen,
   MiniMax). Claude alone has three entry modes (SDK worker, Code Mode, console).
4. **Features write and join core tables directly.** For example two heartbeat
   freshness checks (`store/heartbeat/delegation.rs`, `executions.rs`) are single
   SQL statements joining `turns`, `sessions`, `interaction_instructions` or
   `general_deliveries`, `conversation_inputs`, `native_collections` and
   `incoming_updates`. A change to how any one of them records a turn breaks
   the heartbeat silently.
5. **Captured epochs.** 42 call sites of `admission_epoch_on` in 21 files. Standing
   records (heartbeat producer, Matrix inbox selection, live context,
   workflows, foreground returns) store the epoch current at configuration and
   retire themselves when it changes.
6. **Static configuration lists** decide reachability: `matrix_targets` (at most
   16 entries), `claude_quota_resume_topics`, per-harness `*_foreground` blocks,
   named targets with a fixed `harness`.

## 2. What failed on 2026-12-08, by class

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

The same classes appear in earlier records (2026-12-05 coherence audit,
2026-12-06 architecture review). Each fix today was correct locally and added
a branch; none removed a class.

## 3. The core model

The core owns ten things and their invariants: seven objects (conversation,
session, original, queue, turn, result, goal) and three mechanisms that every
module depends on (hold, controller, event stream with its outbox). Everything else is a
module (§5). Names are the existing ones where they already exist.

**Conversation** (today: topic). A durable place with one owner (the being on
this host), its paired human (whether a conversation may have several human
participants is to be verified against today's code before step 3; §7.2), one workspace path and one *selected harness*.
Identity: a Gateway-allocated conversation id. It never contains a provider
thread id. The selected harness changes only by an explicit, attributed
`select_harness` command (human or owner), never by a module as a side effect.

**Session** (today: native binding). The current native session of a
conversation on its selected harness: `{conversation, harness, native_session,
revision}` (already `ExecutionBinding`). A conversation has at most one live
session per harness and exactly one *current* session. Changing harness opens a
new session in the same conversation, seeded by a continuity summary; the old
session is archived read-only, never deleted.

**Original** (today: conversation input / instruction). An immutable input with
author, source surface, text, attachments, reply reference and receipt id. The
three receipts of [human original delivery](human-original-delivery.md)
(reception, incorporation, publication) are core state. A module may *propose*
an original (heartbeat batch, session request, Matrix message); it enters the
same admission with its author attribution. No surface or author has a separate
admission path.

**Queue**. Per conversation, ordered by capture time; human originals sort
ahead of module originals. Each item is in one phase:
`queued → submitting → accepted → answered`, or `retained_unsent` (known not
sent, retried by the delivery loop), or `uncertain` (exposure recorded, outcome
unknown; fences the session, never replayed, shown to the human with a
resolve action). These are today's phases.

**Turn**. One adapter execution that consumes one or more originals from the
queue. A running turn can take a later original by *steer* when the adapter
offers it; otherwise the original stays queued. At most one turn runs per
session.

**Result**. The turn's terminal outcome: `completed(text, artifacts)`,
`refused_before_work(reason, reset?)`, `interrupted` or `uncertain`. A quota
refusal is a `refused_before_work` with a reset time; the original returns to
`retained_unsent` on the same session. Results are published by projection
modules, not by the core.

**Goal**. An ordinary per-session object: `{objective, status (active | paused |
met | cleared), budget?, accounting?, native_goal_ref?, updated_by,
updated_at}`. Gateway's record is authoritative. The session that owns it can
read, set, pause, resume or clear it *at any time* through its controller,
inside or outside a Gateway turn, and so can the paired human. Every change is
visible in the conversation (visibility, not prohibition). The core stores and
mirrors the goal; it never schedules work for it. Continuation exists only
where the harness provides it natively (Codex thread goal with its exact
identity and accounting, Claude `/goal`). Where the native feature lacks an
operation (Claude Code has no supported pause), the adapter enforces it by
suppressing the native continuation, visibly (inferred design, to be verified
against Claude Code in the conformance suite; today's in-progress
human-waiting guard uses a Stop hook for the same purpose). A harness without a native goal
keeps the object as a visible record only. No timer, poller or autonomous
continuation is introduced.

**Core invariants** (each is a test in the parity suite):

- I1. A human original, once received, is never lost silently and never
  answered twice. An original whose outcome is `uncertain` reaches the paired
  human with its receipt and a resolve action (retry as new, mark answered,
  retire); it is never replayed automatically.
- I2. One writer per native session; an uncertain exposure fences only that
  session.
- I3. The harness never appears in an address, a routing key or a module
  subscription; modules see conversations and sessions.
- I4. No module stores a value whose change silently retires it (no captured
  epochs). Holds are explicit objects with an owner, a scope and an expiry.
- I5. A pending human original always takes precedence over module work and
  goal continuations in the same conversation. A human original steered into a
  running module-originated turn and acknowledged (`accepted`) satisfies I5.
- I6. A received original that is known unsent (`retained_unsent`) is retried by
  the core delivery loop (today: 15 s doubling to 10 min) until incorporated
  or retired by the owner with a receipt; late originals are offered to the
  next turn as a packet. This is today's
  [human original delivery](human-original-delivery.md) contract, moved into
  the core unchanged.
- I7. Changing harness never replays an `uncertain` original. It travels to
  the new session only as visible context in the continuity seed, marked
  uncertain.

## 4. Adapter contract

One contract for every harness. Today's `daimon-gateway.claude-turn/v2` JSONL
protocol already has most of it (`start`, `prepare_submission`,
`submission_decision`, `input_accepted`, `outcome` in
[the Claude worker protocol](../adapters/claude/README.md); `steer_*`,
`native_progress` and `controller_call` frames in the `gateway-worker.mjs`
workers); the contract generalizes it and makes Codex one
more adapter instead of an in-process special case.

**Descriptor** (returned at adapter start, versioned): harness name and
version; capabilities: `resume`, `steer`, `interrupt`, `external_writer`
(another writer can type into the native session, as a human in the Claude
console's terminal; the adapter reports such input as an attributed original
after the fact, and the core treats the session as possibly written between
turns),
`native_goal: {set, clear, pause?}`,
`attachments` (kinds), `acceptance_receipt`, `work_receipt`,
`identity_readback`, `quota_probe`, `controller_tools`. Gateway routes on capabilities,
never on the harness name.

**Operations, Gateway → adapter:**

| Operation | Required | Meaning |
|---|---|---|
| `open(conversation, workspace, identity, seed?)` | yes | Create or resume the native session in that workspace; standing-identity readback (or attestation where no readback exists) is a precondition; return `native_session` |
| `submit(turn, originals[])` | yes | Two-phase: adapter sends `prepare`, Gateway records exposure, replies `commit`; only then the prompt goes to the model |
| `steer(original)` | if `steer` | Deliver into the running turn; answer `accepted` or `declined` (then it stays queued) |
| `interrupt(turn)` | if `interrupt` | Stop that turn at the next safe boundary; never affects other sessions |
| `goal_sync(goal)` | if `native_goal` | Mirror the core goal into the native goal; enforce a pause the harness lacks by suppressing native continuation |
| `relocate(workspace)` | yes | Move the session's working state; settled only when the adapter confirms |
| `probe()` | yes | Model-free health, identity readback, and quota state where `quota_probe` is declared |

**Events, adapter → Gateway:** `accepted(original)`, `progress(text|draft)`,
`controller_call(op, args)`, `outcome(result)`. `outcome` is the only terminal
event; a missing outcome after exposure is `uncertain`. Quota is an `outcome` of
kind `refused_before_work` or a `probe` field; the adapter never chooses another
provider.

**Mapping (current code → contract):**

| Harness | Transport today | Gaps to close |
|---|---|---|
| Claude (SDK, Code Mode, console) | JSONL worker, claude-turn/v2 | Three entry modes become one adapter with a `mode` option; console `relocate` (#1445); controller outside turns |
| Codex | In-process app-server (`src/codex.rs`) | Wrap as an adapter (in process at first, behind the same trait); `codex_thread_id` becomes `native_session` |
| Antigravity | ACP worker | No steer (declares none); no native readback |
| Muse | MSP worker | No outbound controller yet |
| Goose, Qwen, MiniMax, others | ACP worker | As today; `open` creates fresh sessions only |

### 4.1 Minimal reference harness and conformance suite

The base adapter is a *minimal reference harness*, and the core is proved
against it before any production harness is moved. The idea follows Microsoft
Research's **Freehand** (observed 2026-12-08: repository
[microsoft/FreeHand](https://github.com/microsoft/FreeHand), MIT License,
Python, PyPI `freehand-ai`, preview releases v0.1.0-v0.1.3 of 2026-12-03 to 12-06,
marked alpha; paper "Freehand: The Bitter Lesson Comes to Agent Harnesses",
[arXiv:2612.02442](https://arxiv.org/abs/2612.02442), submitted 2026-12-01).
Freehand gives the model a runtime description of about 200 words, one `bash`
tool, control over its own context and a meter for context, cost and time; its
authors report better scores at lower cost than mainstream harnesses (Codex,
Claude Code, Gemini CLI, OpenCode, Pi) with
frontier models, and the reverse with weaker models (their claim, not verified
here). Relevant to us: it exposes **Agent Client Protocol v1** (`freehand acp`:
`initialize`, `session/new`, `session/prompt`, `session/cancel`,
`session/load`, per-session MCP servers); a second prompt in a busy session is
rejected rather than turned into a steer; there is no native goal; and it has
**no sandbox** (commands run with the caller's permissions).

What we take from it is the contract's minimality, not necessarily the program:

1. **Reference adapter** (`adapters/reference/`, in this repository): the
   smallest implementation of §4 over the existing ACP worker path. Two
   backends behind the same adapter: a deterministic *fixture* backend (no
   model, no network; scripted replies, refusals, quota results, crashes and
   lost outcomes, like today's `parity_soak` fixture worker and canary worker)
   and, once an owner approves a contained body for it, Freehand over ACP as
   the minimal real harness. Its minimal profile declares only `resume`, `interrupt` and
   `acceptance_receipt`, so the absent-capability paths (no steer, no native
   goal, attestation instead of identity readback) are exercised by default.
   On Freehand, `relocate` is a new session plus a continuity seed, because
   `session/load` requires the saved working directory.
2. **Conformance suite** (`tests/adapter_conformance/`): black-box tests of the
   adapter contract and of the core invariants I1-I7 through a fixture
   Gateway: two-phase submit, exactly one terminal `outcome`, `uncertain` on a
   missing outcome after exposure, quota as `refused_before_work` with no
   provider change, declined steer leaves the original queued, interrupt
   affects one turn, `relocate` settles, a hold suppresses native goal
continuation, controller calls outside a turn,
   stale-capability refusal after `select_harness`, restart recovery and
   `retained_unsent` retry. Each test runs under the capability profiles
   that declare what it needs; the fixture backend runs under several
   (minimal; plus a `steer` that declines; plus `controller_tools`; plus
   `external_writer`). **Every adapter must pass it** before it serves a
   conversation through the core: reference first, then Claude (each mode),
   Codex, Antigravity, Muse, Goose/Qwen/MiniMax and any new harness.


### 4.2 Controller

**Controller** (the session's tool surface into Gateway): a per-session
capability issued at `open`, valid for the life of the session, not of a turn.
Its authority is the session identity and revision: after `select_harness`
or an archive, the old capability is refused. Operations: `goal_*`, `targets`,
`session_request`, `inputs`, plus whatever modules register (§5). A call
outside a turn writes core state (goal record, requests, receipts) directly,
without taking the session's writer lock; only `goal_sync` into the native
session waits for the writer (I2). Every call is attributed to the session
and visible in the conversation; module-registered operations get the same
rule. This removes the `NO_TURN` refusal class while keeping
attribution exact.

## 5. Modules on top of the core

A module is code that uses only these interfaces:

1. **Events** (read): an append-only core event stream, written through a
   transactional outbox in the same SQLite transaction as the state change it
   reports (so no event is lost or invented on crash), and delivered at least
   once to each consumer by cursor: original received /
   phase changed, turn started / outcome, session opened / archived, goal
   changed, harness selected. Modules keep their own tables keyed by
   conversation and session ids.
2. **Propose** (write): `propose_original(conversation, author, payload)` into the
   ordinary queue. The only way a module causes model work.
3. **Hold** (write): `hold(scope, owner, reason, lease)` / `renew` /
   `release(hold)`. A hold is a renewable lease: its owner renews it; a hold
   whose owner is gone or whose lease lapses is recovered as an orphan by the
   core and released with a receipt. Built on the existing `interaction::session_hold`. Scope is
   one session or one conversation. Admission skips held scopes; an expired
   hold is released by the core. Holds never retire standing records: module
   producers stay live under a hold and only their admission is skipped.
   Native goal continuation does not pass through the core queue, so while a
   hold covers a session, `goal_sync` suppresses it.
4. **Controls** (register): a named controller operation or owner-socket
   command with its schema and authority (session, paired human, owner).
5. **Projections** (subscribe): render results and receipts to a surface.

| Module | Uses | Notes |
|---|---|---|
| Heartbeat / alerts attention | events, propose, controls | Its producer is keyed by conversation; it never reads `turns` or `sessions` tables; no epoch (F1, F2) |
| Stop / interrupt / maintenance | hold, adapter `interrupt` | Per-topic stop = interrupt + hold on one session. Target for the bounded multi-conversation Stop (pending the paired human's yes): human-only with typed confirmation; per conversation an interrupt plus an expiring hold, each with a receipt; released in a single step; no admission epoch; never accepted from the automated owner socket (F4) |
| Quota and Claude pool | events (outcomes), probe, hold | Pool rotation of accounts *within* a provider stays; switching provider is never automatic (F3) |
| Routing and targets | events, controls | Destinations derive at call time from owned conversations, signed Tribe membership and mailbox bindings; signed membership is itself the consent. No static list; an owner deny override may exist only as a pointer to a signed policy record, never a copied list (F7) |
| Migration and workspaces | core `select_harness`, adapter `relocate` | Harness move = new session + continuity seed in the same conversation; workspace move settled by the adapter (F8) |
| Publications (Telegram, web, Home) | projections | TeleDaimon and the web are projections; no admission code (F5) |
| Matrix / Tribe / mailbox | propose, projections, controls | Incoming Matrix messages are originals with a Matrix author; outgoing replies are a projection |
| Observer, creation, workflows, session requests, voice/live | propose, events, controls | Voice enters as an original with a transcript; delegations are ordinary originals (#1442 class) |

Modules may be removed or disabled without breaking the core; the core never
calls a module synchronously on the turn path, except the admission check of
active holds.

## 6. How the core removes each failure class

**Refactor versus policy.** The refactor changes structure, not behaviour. Three
of the classes also needed a policy decision, and the paired human already made
each one on 2026-12-08: no automatic cross-provider fallback (original
558be2d6), global Stop disabled until it is bounded (3acd59b6), static lists
replaced by live pointers (6b021631). Those policies are delivered by their own
pull requests (#1440, #1454, and the Matrix live-query change), not by the
refactor. Each refactor step preserves the behaviour current when it starts;
the table shows why the core makes the decided policy cheap to keep.

| Class | Mechanism in the core | Old code that can be deleted when moved |
|---|---|---|
| F1 Captured epoch | I4: holds are explicit objects; producers key on conversation id | `admission_epoch_on` reads (42 calls, 21 files); `rearm_after_stop` (#1450) |
| F2 Codex-specific ownership | Session is `{harness, native_session}`; heartbeat uses events | `codex_thread_id` joins in heartbeat and delegation |
| F3 Cross-provider fallback | Harness changes only via `select_harness`; quota is a result | `provider_fallback.rs` (app 706 + store 1,176 lines), `general_quota` continuation routing |
| F4 Global Stop | No global admission state; stop = per-scope holds with expiry that retire nothing; a human-only, bounded multi-conversation route at most | Global Stop transaction paths in `stopping.rs` |
| F5 Per-harness entry | One admission for every surface and author; adapter capabilities | `takes_general_claude_route` and per-surface × harness refusals |
| F6 Controller only in turns | Controller is per session, not per turn | Turn-correlation guards for goal/session_request |
| F7 Static lists | Targets resolved at call time; policy per conversation | `matrix_targets`, `*_quota_resume_topics` lists (no static override remains) |
| F8 Side state | `relocate` and quota `probe` are adapter duties | Console-specific settle paths in Gateway |

## 7. Migration strategy (strangler)

**Rule:** the core is built beside the current code; features move one at a
time behind the same external behaviour (owner-socket commands, client API v1,
Telegram and web output, worker protocol); old code for a feature is deleted
once its move is complete (below); nothing moves without its gate.

**Gates for every step** (all must be green):

- the adapter conformance suite (§4.1) for every adapter the step touches;
- the moved feature's own fixture-Gateway IO journeys in `tests/` (for example
  `tests/stopping_io.py`, the heartbeat and routing journeys), plus a
  recorded-trace replay: synthetic traffic captured from the old path is
  replayed into a *separate* fixture Gateway on the new path and must yield
  the same receipts and projected text after normalizing ids and timestamps. Old and new paths never write to the
  same store, so no original is submitted twice;
- `scripts/parity_soak.py --smoke` in CI, extended in step 2 with Antigravity,
  Muse and a console route that runs the real console worker against a tmux
  stub (today it covers four routes and only models the console's stream);
- `standing_identity_parity.py` on every adapter touched;
- one canary deploy with rollback copy, one deploy at a time, then an observed
  check on a real path.

Step 1 handles no production traffic: its gates are the conformance suite and
the existing CI only, and it does not depend on step 2. Gates reduce risk;
they do not prove the absence of breakage. Paths not
covered by a fixture (real Telegram, real consoles, voice) are named in each
step's pull request and checked live after the canary.

**Steps:**

1. **Minimal reference harness, core and conformance suite** (no production
   traffic). Build the core objects and invariants (§3) with the reference
   adapter (fixture backend) and the conformance suite (§4.1). The core is
   tested first against this minimal adapter only. "Beside" means: the core
   and the reference adapter live in their own crate/module that the release
   binary does not wire in, with no production store migration; the existing
   ACP worker path is reused unchanged (one new caller). Freehand over ACP joins as
   the reference's real backend when an owner approves a contained body for it.
2. **Baseline of today's external behaviour.** Record the external contracts as
   fixtures (owner-socket command set, client API v1 responses, Telegram/web
   projection per route); add I1-I7 as tests against today's code; extend
   `parity_soak` as above.
3. **Existing adapters onto the contract.** Version the worker protocol as
   `daimon-gateway.adapter/v1` (a superset of claude-turn/v2). Claude (its three
   entry modes as one adapter with modes), Codex (wrapped in process behind the
   same trait), Antigravity, Muse and the ACP harnesses each pass the
   conformance suite before serving any conversation through the core.
4. **Event outbox.** First as a shadow: a checker compares the core read model
   with the live store, nothing consumes it. Before the first consumer, at the
   latest with step 5.1, the event stream becomes a transactional outbox:
   written in the same SQLite transaction as the state change, small and
   covered by its own tests, so a consumer never sees a lost or invented
   event.
5. **Feature moves**, one pull request each. First, delete the
   Codex-versus-portable duplicate paths (§7.1); then, ordered by incident cost
   and independence:
   1. goal as a per-session object + session-scoped controller (F6);
   2. heartbeat on events/propose (F1, F2);
   3. stop and maintenance as holds (F4);
   4. quota as result + pool, no provider switch (F3; #1440 lands first);
   5. single admission for all surfaces and authors (F5);
   6. targets resolved at call time; Matrix as module (F7);
   7. migration/workspaces via `select_harness` + `relocate` (F8);
   8. publications, observer, workflows, voice.

   Before 5.1 the conformance suite includes a Claude goal-pause parity test
   (pause and resume behave the same on Claude as on the reference).

   Each move: the new path behind a per-conversation switch (exclusive: one
   path writes for a conversation at any time). The switch flips only when the
   conversation is at rest (no running turn, no submitting or uncertain
   original); the conversation's state is carried to the new path, and the
   feature dual-writes the old tables until step 6 so the old path and a
   rollback can still read them. Gates green, canary on one
   conversation, then all. The old path and the switch are deleted by a
   follow-up pull request, after the switch has been fully on for one release and
   seven days without a regression in that class.
6. **Core owns the store.** When no feature reads core tables directly, the core
   tables become the source. Schema changes are additive until then; each
   release keeps the previous release able to read the database (rollback),
   and old tables are dropped only one release after nothing reads them.

### 7.1 Size budgets (acceptance)

The present size is not justified by what Gateway does: about 186,900 lines of
Rust in `src/` plus 23,200 in adapters. The target is the smallest code that
keeps the external behaviour. Budgets are acceptance criteria, counted as
non-blank, non-comment lines of non-test code (tests are counted and reported
separately, not budgeted):

| Part | Budget | Today (approximate) |
|---|---:|---:|
| Core (§3, §4 contract, §4.2 controller, delivery loop, store) | ≤ ~10,000 | ~29,700 core candidates, spread over Codex and portable copies |
| Each adapter, including the reference | ≤ ~1,500 | Claude 16,500 (three modes); Codex 9,600 in process; ACP 4,400; Muse 1,300; Antigravity 600 |
| Each module | ≤ ~3,000, and a stated budget in its pull request | heartbeat 11,500; routing 20,000; Matrix/Tribe 12,200; publications 11,800 |
| All modules together | ≤ ~30,000 | ~150,000 |

A part that exceeds its budget is not accepted as moved; the step must cut it
or argue in its pull request, for the reviewer, why the budget is wrong.

**Every step reduces the total.** `scripts/size_budget.py` (part of step 1)
reports lines per part and the repository total; CI prints it on every pull
request and each release record keeps it. Steps 1 and 2 add the core and the
reference adapter beside the old code, capped by their budgets; they are the
only additions. From step 3 on, every step is net negative in total lines, or
it is not merged.

**Duplicates go first.** The first deletions remove the Codex-versus-portable
duplicate paths (§1.2 fact 1): once Codex runs behind the adapter contract
(step 3), each feature keeps one path and the Codex-specific copy
(`codex_thread_id` joins, `Harness::Codex` branches, in-process special cases)
is deleted before any other feature move starts.

**Measures of progress:** total lines per release against §7.1; lines deleted per step; `Harness::` branches outside
adapters (target: zero); `admission_epoch_on` calls (target: zero); incidents per
class.

### 7.2 Risks named by the review

1. **Cross-body takeover** (another body of the same being taking over a
   conversation or session) is core, not a module: it has its own conformance
   tests (exact handover, no second writer, no lost original).
2. **Multi-human conversations.** Whether any conversation has more than the
   paired human as an author is to be verified in code and data before step 3;
   the core model changes if it does.
3. **Holds** are renewable leases with orphan recovery (§5), so a crashed
   holder can never leave a conversation stopped.
4. **Regression per class.** From step 2, every F-class fix adds an invariant
   test to the suite, so a class once removed cannot come back unseen.
5. **Claude goal pause** has no native operation; the parity test before 5.1
   decides whether adapter suppression is enough.
6. **Archived sessions on shared disks.** Archived sessions are kept read-only,
   never deleted, under a retention and compaction policy (compressed
   transcripts, size reported by `size_budget.py`'s storage line) so they do
   not fill disks shared by every body on a host.

**Rollback:** each step is a deploy with the previous release kept; until the
old path is deleted, the per-conversation switch returns one conversation to
it without a deploy.

## 8. Non-goals and open questions

Non-goals: no change to identity, signed bindings, Matrix semantics, the human
original delivery receipts, Telegram/web appearance, or the worker processes'
security checks. No new background attention, timer or autonomous reply; the
heartbeat module keeps its present authority.

Decisions after review (the designated reviewer approved the direction with
conditions; items marked "pending" still need the paired human):

1. **Multi-conversation Stop:** target is the bounded human-only Stop in §5
   (typed confirmation, interrupt and expiring hold per conversation,
   receipts, single-step release, no epoch, never from the automated owner
   socket). Pending the paired human's yes; until then global Stop stays
   disabled (#1454).
2. **Codex adapter** stays in process behind the adapter trait. The conformance
   suite adds a restart test with a live Codex app-server. It moves out to a
   worker process when the in-process wrapper exceeds its adapter budget, or
   when a Gateway restart cannot keep the live Codex turn's outcome.
3. **Reference backend:** fixture only in step 1; Freehand is optional later,
   in a contained body, on one provider account with no fallback.
4. **Destinations:** no static list. Destinations derive from signed Tribe
   membership and mailbox bindings; the signed membership is the consent. An
   owner deny override may exist only as a pointer to a signed policy record.
5. **Size budgets** (§7.1) are kept; steps 1-2 may add lines within their
   budgets, every later step reduces the total.
