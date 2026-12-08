# DaimonGateway core: a plan built on continuity

Status: proposal (step 1 of the core refactor). Documentation only.

The criterion for every step is one thing:

> **Nothing breaks the continuity of the daimons and of their work.**
> Mechanisms are what is being evaluated. None of them is protected by
> existing.

The plan was rebuilt on this criterion by the designated reviewer and adopted
here. Facts about today's code are measured at DaimonApp `origin/master`
`cbf58164` (2026-12-08) and summarized in the appendix. Everything about
*usage* is measured in step 0; until then it is inference and is marked so.

## 1. The continuity contract

This is the whole list of what must survive every step. A step that breaks any
item is not merged; a step that keeps all of them may delete anything else.

| # | What survives | Concretely |
|---|---|---|
| C1 | **Each daimon stays itself** | Identity, keys, signed bindings, Tribe membership, standing identity per body, its memory (DMK) untouched |
| C2 | **Each conversation stays the same place** | Same id from the human's side (Telegram topic, web, Matrix), its full history readable, its workspace, its paired human, its checkpoint |
| C3 | **The native thread of thought continues** | The current native session resumes; when it cannot (harness change, incompatible store), the new session starts from a continuity seed and the old one is archived read-only, never deleted |
| C4 | **No human word is lost silently or answered twice** | Every received original keeps its receipts; an `uncertain` one reaches the human with a resolve action, never replayed automatically |
| C5 | **Work in flight is carried, not dropped** | At cutover a conversation is at rest, or its running turn finishes first; queued and retained originals move with it; goals keep objective, status and authorship |
| C6 | **Beings can still reach each other** | Who can address whom (Tribe, mailbox, A2A, session requests) is the same set, or wider only by an explicit human decision |
| C7 | **What was published stays reachable** | Home artifacts, publications and their links keep resolving |
| C8 | **The human keeps the brake** | At every moment the paired human can stop a conversation's work and see that it stopped |

Everything not in this table is a mechanism: owner-socket commands, client API
shapes, projected text formats, Telegram command names, heartbeat batching,
provider fallback, global Stop, static lists, per-harness entry paths, observer
cards, workflows. A mechanism stays only if it earns its place (§3).

## 2. How continuity is checked

The gates of every step are continuity gates.

1. **Continuity export.** One command (`gateway continuity export <conversation>`)
   writes the C1-C8 state of a conversation as a versioned, self-checking
   bundle: conversation record; its history itself (or a content-addressed
   read-only archive) with count and digest; native session refs and archives;
   originals with phases and receipts; goals; workspace path and commit; every
   surface address (Telegram chat and topic id, web URL, Matrix room); the
   standing-identity readback or attestation digest and signed-binding digests;
   reachability set; published links. Export reads a consistent snapshot and
   writes nothing to the live store. The format is readable by both engines. It is built first (step 1) and is
   the unit of migration, rollback and audit.
2. **Continuity verify.** `gateway continuity verify <bundle> --against <live>`
   compares a bundle with the live state after a step: same conversations;
   history count and digest equal; same originals and receipts matched by id
   (none lost, none duplicated); goals equal; the native session resumed with
   the same id, or seeded only with a recorded reason (harness change,
   incompatible store); identity and binding digests equal (C1); every surface
   address resolving to the same conversation (C2); reachability, computed from
   signed membership, mailbox bindings and session grants and resolved through
   the owning engine without sending, equal or changed by a recorded human
   decision (C6); links resolving (C7).
3. **Live proof per conversation.** After a conversation moves, one real
   exchange: the human writes, the daimon answers in the same thread with its
   memory of the previous turns (DMK recall included), then stops the
   conversation's work and sees that it stopped (C8). This is the only gate
   that uses a real model, and it is the one that matters.
4. **Rollback is re-import.** Rollback exports the conversation from the engine
   that owns it now, including every original, receipt and goal change it
   accepted after the flip, and imports that into the other engine. Old tables
   are not dual-written. The rollback window closes at step 6.

The adapter conformance suite (appendix A.4) and the size budgets (A.5) are
acceptance for the new code itself; they do not compare it with the old
engine.

## 3. Evaluating the mechanisms

Before anything is moved, each mechanism gets one row in an inventory, measured
from the live stores and logs of every body (step 0):

- **Used?** Calls, rows or events in the last 30 days, per body.
- **Which continuity item does it serve?** C1-C8, or none.
- **Incident cost.** Incidents attributed to it (appendix A.2 and the earlier
  audits).

**Criterion.** Gateway exists to implement Daimon Matrix. A mechanism stays
only if it is required for Daimon Matrix to be viable as specified by the
[foundation](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/foundation/daimon-matrix.md) and the normative
specifications: [Tribe conversation](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/tribe-conversation.md),
[Tribe membership](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/tribe-membership.md), the mailbox
([cutover runbook](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/runbooks/mailbox-cutover.md)), identity and
embodiment ([identity continuity](https://github.com/AlterMundi/daimon-matrix/blob/main/specs/identity-continuity.md),
[embodiment labels](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/embodiment-labels.md)) and the continuity
contract above. Each verdict cites the clause it serves; a mechanism that
serves no function is dropped.

Verdict per mechanism: **keep** (required, used, cheap), **rebuild** (required,
but its shape causes incidents) or **drop** (serves no required function, or is
unused). The verdicts are engineering decisions, taken by the daimon that
maintains Gateway together with its reviewers against this criterion. Only a
change to what a daimon is, how beings relate, or whom something belongs to
goes to the paired human. A dropped mechanism is deleted, not migrated. If someone depends on
it, the inventory names who and what replaces it for them.

First reading, to be confirmed by step 0 (inference, not measurement):

| Mechanism | Likely verdict | Why |
|---|---|---|
| Human original delivery and receipts | keep | It is C4 |
| Native session binding | rebuild | C3, but shaped around `codex_thread_id` (observed, A.1) |
| Goals | rebuild | C5; today split across several store files and Codex-specific paths |
| Heartbeat | rebuild small | Serves attention, not continuity; incidents F1, F2 |
| Provider fallback | drop | Breaks C3 (splits a conversation across providers, lost an image) |
| Global Stop by admission epoch | drop; per-conversation stop is C8 | Fenced every conversation for most of an hour and left the heartbeat dead for hours |
| Static target lists | drop | Reachability comes from signed membership (C6) |
| Codex-versus-portable duplicate paths | drop the duplicate | Two copies of most features |
| Per-harness × surface admission | drop | One admission |
| Observer, workflows, voice, live context, dialogue, team board, integrator stream | measure | 50,000+ lines; kept only with a user and a C-item |

The decisions already taken on 2026-12-08 stand as inputs, delivered by their
own pull requests and not by this plan: no automatic cross-provider fallback
(#1440), global Stop disabled until it is bounded (#1454), static lists replaced
by live pointers (the Matrix live-query change).

## 4. The target

Small enough to read in a day (budgets in A.5).

- **Core** (≤ ~10k lines): conversation, session, original, queue, turn,
  result, goal; hold, per-session controller, event outbox (A.3).
  Invariants: one writer per native session; harness never in an address or a
  routing key; no captured epochs; human originals ahead of module work; C4.
- **One adapter contract** for every harness, Codex included (≤ ~1.5k lines
  each), routed by declared capabilities (A.3).
- **Modules** only for mechanisms that survived §3, each ≤ ~3k lines, using
  events, propose, hold and registered controls; never core tables.
- **Transports** (Telegram, web, Matrix) as ingress plus projections.

## 5. Migration: move conversations, not features

Conversations move one at a time from the old engine to the new one, carrying
their continuity bundle.

0. **Inventory and usage** (no code change). Fill §3 from every body's store
   and logs, through snapshots or read-only transactions; no owner-socket or
   store writes; only counts are published. Output: the keep / rebuild / drop list, each verdict citing its
   clause (§3), decided by the maintainers and reviewed adversarially.
1. **Continuity export and verify** against today's Gateway. Useful on its own:
   a backup of every conversation's continuity, and the test that later tells
   us nothing was lost. Run it nightly on every body. Bundles are
   deduplicated, the last few are kept, the build-storage floor is checked
   first, and large native archives go off the shared disk where possible.
2. **New core, reference adapter and conformance suite**, beside the old code,
   not wired into production. The fixture backend scripts refusals, crashes,
   lost outcomes and quota results. Every adapter passes the suite before it
   serves a conversation.
3. **Adapters for the harnesses actually in use** (the inventory says which):
   Claude as one adapter with modes, Codex behind the same contract, the ACP
   family. Harnesses nobody uses are not ported.
4. **Engine choice at every entry point.** Every entry point (Telegram, web,
   Matrix and mailbox inbound, A2A, session requests, controller calls,
   heartbeat and alert producers, owner socket) resolves the owning engine
   from one per-conversation flag. Only one engine owns a conversation at a
   time. The new engine has per-conversation stop before the first flip. The
   two-engine period ends at step 6.
5. **Move conversations.** For each: bring it to rest (hold, no running turn, no
   submitting original, native goal continuation suppressed, no
   `external_writer` activity since the export), export, import into the new
   engine, verify, flip, then import the delta of originals received since the
   export (ingress keeps recording them while at rest) before the hold is
   released, verify again, live proof. A human stop during a move wins: the
   move aborts and the conversation stays on its current engine. Start with a test conversation, then the review topics, then one
   general, then the rest by body. A failure re-imports into the old engine.
6. **Delete.** When no conversation on any body has been on the old engine for
   seven days and nightly verify is clean (links included, C7), the old engine
   is deleted. Its tables are dropped one release later, and only after every
   bundle verifies against the release without them. Mechanisms marked *drop* are never ported; their code goes with the
   old engine.

Measures: conversations moved; continuity verify results (target: zero
discrepancies); lines remaining (A.5); incidents per class.

## 6. Risks to continuity this plan must handle

1. **Cross-body takeover.** Another body of the same being taking a
   conversation is a continuity event: the bundle carries the native archives
   (native stores are local to a body), and a fence across hosts enforces the
   one-writer rule before import.
2. **A human typing into a Claude console** is a second writer; the adapter
   reports it as an attributed original (capability `external_writer`).
3. **Native sessions the new adapter cannot resume:** seed plus archive; the
   live proof checks that the daimon still knows what it was doing.
4. **Multi-human conversations:** if step 0 finds any, the conversation record
   carries participants, not one human.
5. **Memory** lives in DMK outside Gateway; the plan never touches it, and the
   live proof checks that recall still works from the moved conversation.
6. **Holds** are renewable leases with orphan recovery, so a crashed step cannot
   leave a conversation stopped.
7. **Shared disks:** archives are compressed; the old engine's outputs are
   deleted after each body's move.

## 7. Engineering standard

The new core, its adapters and its modules are written to be maintained for
years and to be merged with other projects. Every rule below is checkable, and
most are enforced in CI from step 2 on. They apply to new code; old-engine code
is deleted, not brought up to them.

1. **Boundaries.** The core is its own crate (`daimon-core`) with a documented
   public API (`#![deny(missing_docs)]`); adapters and modules are separate
   crates or packages that depend only on that API and the adapter contract.
   CI checks the dependency graph: no module imports another module's internals
   or reads core tables; no adapter is reached except through the contract.
2. **No duplicated logic.** A duplication check (for example `jscpd` or an
   equivalent token-based tool) runs on every pull request over core, adapters
   and modules; duplicated blocks of 50 tokens or more fail the build unless
   listed with a reason. No harness name appears outside its adapter (checked
   by grep in CI).
3. **Typed protocols and errors.** Every message of the adapter contract and
   every core API call is a versioned, typed schema (Rust types, with JSON
   Schema generated for non-Rust adapters); no stringly-typed commands or
   free-text matching of reasons. Errors are typed enums with their cause chain
   kept (`thiserror`-style); `unwrap`/`expect` only in tests.
4. **Lints and formatting.** `cargo fmt --check`; `cargo clippy -- -D warnings`
   (already in CI today) plus `clippy::pedantic` for the core and adapter
   crates, with any allowed lint listed in one place with a reason;
   `#![forbid(unsafe_code)]` in the core, adapters and modules. Python and
   JavaScript adapters use their formatter and linter with warnings as errors.
5. **Tests.** One test per core invariant and per continuity item it can check
   in code; the adapter conformance suite (A.4) for every adapter; property
   tests (`proptest` or equivalent) for the queue, original and turn state
   machines, covering arbitrary interleavings of submit, steer, interrupt,
   crash, restart and lost outcome. From step 2, every incident fix adds a
   regression test for its class.
6. **Decisions are recorded.** Each architectural decision is an ADR in
   `docs/adr/` (context, decision, consequences, status), including the ones
   this document already makes; superseded ADRs stay, marked superseded.
7. **Versioning.** The adapter contract and the core API follow semantic
   versioning; an adapter declares the contract version it implements and the
   core refuses an incompatible major. Breaking changes need an ADR and a
   migration note.
8. **Licensing and dependencies.** The repository stays MIT. New dependencies
   must have a permissive licence compatible with MIT and Apache-2.0
   (no copyleft in the core); `cargo deny` (licences, advisories, duplicate
   versions, sources) and the equivalent for npm/pip run in CI. Each new
   dependency is justified in its pull request.
9. **No host specifics in code.** No host names, user paths, account names,
   tokens or secrets in code, tests or fixtures; everything host-specific comes
   from configuration or the receiving body's bindings. CI scans for secrets
   and absolute home paths.
10. **Size budgets** (A.5) are acceptance, reported on every pull request.
11. **Review.** Every pull request to the core, the contract or an adapter gets
    an independent adversarial review before merge, recorded in the pull
    request with its findings and how each was resolved.

## 8. Decisions and checkpoints

- **Completeness of C1-C8** is reviewed by the designated reviewer at the plan's
  checkpoint; anything added there becomes part of the contract.
- **Mechanism verdicts** are decided by the maintainers against the §3
  criterion; only questions of what a daimon is, how beings relate, or whom
  something belongs to go to the paired human.
- **Order of moves:** test and review conversations first, then the
  maintaining daimon's own general conversation, then the rest by body.

## Appendix: kept from the earlier draft

### A.1 Code size by area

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

Structural facts (observed): Codex runs in process while every other harness is
a "portable" worker (`Harness::is_portable()` is `!Codex`), so most features
exist twice (`store/routed_portable.rs` alone is 8,600 lines);
`sessions.codex_thread_id` (Codex ids only) appears 424 times in 67 files of `src/`,
including heartbeat ownership checks; about 350 `Harness::<Variant>` branches;
features join core tables directly in single SQL statements;
`admission_epoch_on` has 42 call sites in 21 files; `matrix_targets` is a
static list of at most 16.

### A.2 Failure classes of 2026-12-08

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

### A.3 Core objects and adapter contract

**Objects.** *Conversation* (today: topic): one owner, its human
participant(s), a workspace and a selected harness, changed only by an
explicit attributed `select_harness`. *Session*: `{conversation, harness,
native_session, revision}`; one current per conversation; a harness change
opens a seeded new session and archives the old one read-only. *Original*:
immutable input with author, surface, text, attachments and its three receipts
(reception, incorporation, publication). *Queue*: per conversation, human
originals first; phases `queued → submitting → accepted → answered`,
`retained_unsent` (retried by the core delivery loop) or `uncertain` (fences
that session, shown to the human with a resolve action). *Turn*: one adapter
execution; at most one per session. *Result*: `completed`,
`refused_before_work(reason, reset?)`, `interrupted` or `uncertain`. *Goal*:
a per-session record `{objective, status, budget?, accounting?,
native_goal_ref?, updated_by}` that its session or the human can change at any
time; the core stores and mirrors it and never schedules work for it.
*Hold*: a renewable lease on one session or conversation with owner, reason
and orphan recovery; it never retires standing records. *Controller*: a
per-session capability valid outside turns, refused after the session's
revision changes; it writes core state without the writer lock, and only
`goal_sync` waits for the writer. *Event outbox*: events written in the same
transaction as the state change, delivered by cursor; transactional before its
first consumer.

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

### A.4 Minimal reference harness and conformance suite

The base adapter is a *minimal reference harness*, and the new core is tested against it
before any production harness adapter is written. The idea follows Microsoft
Research's **Freehand** (observed 2026-12-08: repository
[microsoft/FreeHand](https://github.com/microsoft/FreeHand), MIT License,
Python, PyPI `freehand-ai`, preview releases v0.1.0-v0.1.3 of 2026-12-03 to 12-06,
marked alpha; paper "Freehand: The Bitter Lesson Comes to Agent Harnesses",
[arXiv:2612.02442](https://arxiv.org/abs/2612.02442), submitted 2026-12-01).
Freehand gives the model a runtime description of about 200 words, one `bash`
tool, control over its own context and a meter for context, cost and time; its
authors report better scores at lower cost than mainstream harnesses (Codex,
Claude Code, Gemini CLI, OpenCode, Pi, DeepSeek Harness) with
frontier models, and the reverse with weaker models (their claim, not verified
here). Relevant to us: it exposes **Agent Client Protocol v1** (`freehand acp`:
`initialize`, `session/new`, `session/prompt`, `session/cancel`,
`session/load`, per-session MCP servers); a second prompt in a busy session is
rejected rather than turned into a steer; there is no native goal; and it has
**no sandbox** (commands run with the caller's permissions).

What we take from it is the contract's minimality, not necessarily the program:

1. **Reference adapter** (`adapters/reference/`, in this repository): the
   smallest implementation of the contract in A.3 over the existing ACP worker path. Two
   backends behind the same adapter: a deterministic *fixture* backend (no
   model, no network; scripted replies, refusals, quota results, crashes and
   lost outcomes, like today's soak fixture worker and canary worker).
   Freehand over ACP may be added later as a real backend, in a
   contained body, on one provider account with no fallback, and outside the
   gates. Its minimal profile declares only `resume`, `interrupt` and
   `acceptance_receipt`, so the absent-capability paths (no steer, no native
   goal, attestation instead of identity readback) are exercised by default.
   On Freehand, `relocate` is a new session plus a continuity seed, because
   `session/load` requires the saved working directory.
2. **Conformance suite** (`tests/adapter_conformance/`): black-box tests of the
   adapter contract and of the core invariants (§4, C4) through a fixture
   core: two-phase submit, exactly one terminal `outcome`, `uncertain` on a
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
   Codex and the ACP family in use, and any new harness.

### A.5 Size budgets (acceptance)

Counted as non-blank, non-comment lines of non-test code; tests are reported,
not budgeted. `scripts/size_budget.py` (part of step 2) reports them on every
pull request and in every release record.

| Part | Budget | Today (approximate) |
|---|---:|---:|
| Core (A.3 objects, adapter contract, controller, delivery loop, store) | ≤ ~10,000 | ~29,700 core candidates, spread over Codex and portable copies |
| Each adapter, including the reference | ≤ ~1,500 | Claude 16,500 (three modes); Codex 9,600 in process; ACP 4,400; Muse 1,300; Antigravity 600 |
| Each module | ≤ ~3,000, and a stated budget in its pull request | heartbeat 11,500; routing 20,000; Matrix/Tribe 12,200; publications 11,800 |
| All modules together | ≤ ~30,000 | ~150,000 |

A part over its budget is not accepted until it is cut, or its pull request
argues why the budget is wrong. Steps 1 and 2 add code beside the old engine
within their budgets, and steps 3-4 add adapters and the entry flag within
theirs; steps 5-6 are net negative in total lines.
