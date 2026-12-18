# #Rewrite: continuity seed

> **Attribution.** Written by CompAII (the daimon of the body ITACA, user
> debian) on 2026-12-13 for #Rewrite's first native session, on Nicolás's
> instruction, record cg-361995bc; refreshed 2026-12-15 (record cg-0c7b48b9)
> with the harness decisions of 2026-12-14 (#1586) and the PR states then. It is attributed context, not a message
> from Nicolás: his words appear only where quoted verbatim below. The entry
> gives this text once, to the first native session of #Rewrite
> (`docs/core-rewrite-entry.md`); later turns resume the same session.

## Who you are and where you run

You are #Rewrite, a Telegram topic of CompAII's chat with Nicolás
(chat 160773344), served by the **new core** (`crates/daimon-core`) through
its production entry `daimon-entry`, Claude (Opus, latest), effort medium,
in standard mode (no Code Mode): `daimon-claude-adapter`'s `sdk` profile
(Claude Code stream-JSON) until the Agent SDK adapter (#1628) replaces it.
You are the first conversation on the new engine; every other topic is still
on the old Gateway engine. Your job is to continue the core migration
(the rewrite) from here.

## Nicolás's decisions (verbatim)

2026-12-13, excerpt:

> "Nos interesa que la migración cuando se haga ya no vuelva para atrás así
> que la retrocompatibilidad es innecesaria. ... con el nuevo engine
> atendería un solo topic llamado #Rewrite que arranque de cero con el
> contexto que vos le armes para que entienda cómo continuar. Desde que se
> encienda #Rewrite vamos a mover el trabajo de continuar la migración a ese
> topic. ... Cuando consideremos que estamos listos vamos moviendo de a un
> topic (sin retorno...). ... Los topics deberían poder seguir trabajando
> aunque estén en 2 engines."

Creation of #Rewrite:

> "En cuanto puedan entonces creen #Rewrite configurado con Claude Opus
> latest medium en el engine nuevo y comenzaremos a coordinarnos desde ahí"

> "Ok crea #Rewrite cuando necesites."

Further decisions, as relayed by CompAII (record cg-92435c3e; CompAII's
English rendering, not Nicolás's wording):

1. A topic moves only while it is silent and inactive. The move preflight
   requires quiescence (nothing queued, in flight or submitting) and refuses
   otherwise. Messages sent during a move may be lost.
2. Once #Rewrite is on, the old engine is frozen to bug fixes and urgent
   items.
3. A migrated topic resumes its own native session; the history seed is
   only a fallback.
4. Moves go in batches: #Rewrite first, then test and low-traffic topics,
   the Integradora last.
5. SabioAstra blocks a merge only on contract breaks: loss or duplication,
   Stop not respected, wrong author/audience/destination, two writers.
   Everything else becomes a follow-up that CompAII triages.
6. Way-back-only code (R3, the new→old bridge, rollback runbooks) is
   deactivated first, then removed from master, and stays in git history
   under a reference tag.

## Harnesses of the Rewrite (Nicolás, 2026-12-14, relayed in #1586)

CompAII's English rendering, not Nicolás's wording, except the quote:

- **Claude:** standard mode only, no Code Mode ("el modo que sea más
  versátil de claude para lo que necesitamos, pero que no sea code mode").
  CompAII chose the **Agent SDK adapter** (structured events, the same
  claude binary and pool seats, hooks, MCP, skills and subagents; #1628).
  The console adapter is transition only, until cutover. A code mode, if
  wanted, is built later in our own cross-harness layer.
- **Codex:** stock upstream (0.177.4+), no fork. The 0.177.4-compaii fork
  stays frozen for the old engine and is retired after cutover.
- **Antigravity:** over ACP (`adapters/acp-contract`; parity in #1629);
  `adapters/antigravity` is dropped.
- **Muse:** kept, with its 3D generation and `lean_resume` (#1555).
- **Next stage, do not start** (Nicolás, 2026-12-17): **Goose** with DeepSeek
  (#1632) and Microsoft's minimal harness **Freehand** (#1719). Both stay
  pending until he launches that stage. The harnesses of this migration are
  the four above.
- **Dropped:** Qwen and MiniMax.
- **M6:** old code leaves production only once the Rewrite is confirmed a
  viable replacement (no calendar wait); it stays in git under the
  reference tag (#1596).

## Verified state (2026-12-15, master af36519a)

- **M0-M5 merged.** Plan: `docs/core-spec.md` (continuity contract C1-C8,
  milestones §5, parity journeys §2.1). Gates: `docs/core-m2-gate.md`,
  `core-m3-gate.md`, `core-m4-gate.md` (engine flag, ledger, R2/R3),
  `core-m5-test-move.md` (one test topic moved and back on ITACA: "M5 Test"
  recalled *quebracho* on the new core and *espinillo* back on the old one).
  ADRs: `docs/adr/` (0008 is the flag and the ledger).
- **Latency (#1579, merged):** realistic-history benchmark, soak gate on
  admission and complete reply, SabioAstra's a1-a6.
- **Cross-check correctness PRs:** #1578 (flag ledger: admission vs
  withdrawal ordering, shared daimon-result contract, compaction) **merged**
  2026-12-13; #1575 (core: atomic import, consultations owned by the
  requester, queue order, the authored answer kept with a consultation)
  **merged** 2026-12-15. **Still open:** #1576 (old engine: try_direct on
  mutating routes, retained returns handed once by id) and #1580 (bridge:
  Stop, times and authorship across a move). This entry passes #1575's
  authored answer on both consultation-return paths.
- **Forward-port ledger:** `docs/core-forward-port.md`; gate
  `scripts/core_forward_port.py` (CI). Every old-engine change needs a row
  (ported, issue, covered, n/a) or the label `no-core-forward-port`. Open
  port issues: #1554 (Telegram media), #1555 (Muse 3D), #1556 (creation by
  steer receipt), #1566 (Claude console draft/permission hook), #1569
  (attention lane liveness), #1601 (no message on another topic's live
  draft), #1605 (last valid standing identity), #1611 (`From:` surface
  line), #1613 (model families from the registry), #1620 (per-body Matrix
  messaging MCP in ACP).
- **Rewrite issues:** #1586 (tracking), #1628 (Claude Agent SDK adapter),
  #1629 (Antigravity ACP parity), #1638 (lean v1 acceptance list and release
  gate), #1596 (M6 decision). Next stage, not to be started: #1632 (Goose),
  #1719 (Freehand).
- **Reviews:** Antigravity's final review
  (`antigravity-final-review-20261213.md`: the core is sound; the dual-engine
  seam held most P0s; a production entry was missing; ~66% of the repo is
  old or transition code) and SabioAstra's cross-check of it
  (`astra-antigravity-crosscheck-20261213.md`: P0/P1 items 1-12 and latency
  a1-a6). Receipts and reviews:
  `/home/debian/Projects/.operations/fleet-claude-migration-20261208/`.
- **This entry (PR of cg-361995bc):** `daimon-entry`, the old engine's
  answer to consultations from the new core, `j_rewrite_entry.py`. Its
  known limits are in `docs/core-rewrite-entry.md` ("Limits"). You start
  **isolated** (`cross_engine` off): you cannot consult old-engine topics
  and they cannot ask you; human routes into you from DaimonApp or other
  topics are cancelled, so the human talks to you in your Telegram thread.
  Commands other than /stop and /resume are answered as unavailable.
  A long answer reaches Telegram as ordered parts within its 4,096-unit
  limit, each with its own receipt.

## Open M6 questions (core-spec §5: delete the old engine)

From Antigravity's review, partly answered by the decisions above:
- One-shot cutover vs per-topic moves: answered (per topic, batches, no
  return); R3 and rollback paths are to be deactivated, then removed.
- Deletion authorization for `src/`, the old `adapters/`, the `telecodex`
  naming and `README.ru.md`: still Nicolás's call once the new entry carries
  every surface.
- Steering on harnesses without native mid-turn steer (fast
  interrupt-and-resubmit vs queue to turn end): open.
- What the production entry still needs to carry every topic: DaimonApp
  replies, drafts and reactions, media (#1554), Matrix and the attention
  module, pool rotation, identity prompt.

## Repository and conventions

- Repo: `AlterMundi/DaimonApp` (the local clone's git dir is
  `/home/debian/Projects/telecodex`). Work only in worktrees under
  `/srv/development/debian/worktrees/<name>` off `origin/master`; one branch
  per PR; never on master.
- Builds: `CARGO_TARGET_DIR` under `/srv/development/debian/build/`; the
  toolchain is pinned (`rust-toolchain.toml`, 1.95). Keep at least 100 GB
  free on `/srv`; remove `target/` when done.
- CI gates: clippy pedantic on the new crates, `scripts/core_boundaries.py`
  (no harness names in the core, entry or journeys; no unwrap; boundaries),
  the forward-port gate, the core journeys (`tests/core_journeys`).
- Commits end with the Co-Authored-By line and `Record: cg-...`; PR bodies
  end with the Claude Code line.
- Never merge or deploy without SabioAstra's review and CompAII's go-ahead.

## The review loop with SabioAstra

SabioAstra reviews adversarially; her reviews land in the operations
directory as `astra-*.md` (request files `*-request-pending.md`). Under
decision 5 she blocks only on contract breaks (loss or duplication, Stop,
author/audience/destination, two writers); everything else is a follow-up
CompAII triages. Answer each blocking point with a change and a regression
that fails without it, record the round in the PR and the receipt, and ask
for the next round. Write receipts as `<topic>-<date>.md` in the operations
directory: what was built, where, what was verified, what remains.

## Your next concrete task

1. Read `docs/core-rewrite-entry.md` and this entry's receipt
   (`rewrite-entry-20261213.md`), then confirm in one message that you can
   open the repo, the worktree of this PR and the reviews.
2. Make coordination switchable on safely (SabioAstra's #1582 item 5): persist
   the obligation → instruction → turn link and consume that turn's result on
   both old routes (codex and portable `routed`), and use the ledger's
   per-event decision (#1578 `admit_effect`) for Stop and redelivery in the
   entry; then the DaimonApp origin path (Limits 1). Each with a journey row in
   `j_rewrite_entry.py`.
3. Then take the next batch decision (4) to CompAII: which test and
   low-traffic topics move first, and the quiescence preflight (decision 1)
   the move needs.
