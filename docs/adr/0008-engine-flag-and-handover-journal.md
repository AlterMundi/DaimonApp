# ADR 0008: One engine flag, one ingress journal, one conditional write

Status: accepted (M4, 2026-12-11). Number 0007 is M2's (the consulted obligation waits) and
0009 is the M3 adapters' record. Amends [ADR 0001](0001-core-beside-the-old-engine.md)
(the old engine may depend on one new crate, `daimon-engine-flag`) and
[ADR 0002](0002-adapter-contract-v1.md) (contract 1.1, an addition).

Amended on 2027-01-01 by the cut: there is no second engine, so nothing is handed
over and no owner changes. What stays is the store: who has each conversation,
the journal of what comes to it, and the ledger of what conversations ask each
other.

## Context

M4 (core-spec §5) routes every entry point of both engines by one
per-conversation flag, and R2 (§5.1, as amended by review B1) moves a
conversation between engines without a moment with no owner or two writers:
one durable ingress journal during the handover, the journal position
recorded, owner and revision changed by one conditional write, the external
writer's evidence, and a stop or a crash at any point leaving exactly one
owner.

## Decision

- **A crate both engines use, depending on neither:** `crates/daimon-engine-flag`.
  One SQLite file holds, per conversation, the owner record (engine,
  revision, journal position), the ingress journal, each engine's journal
  cursor, the handover in progress and its history. Every change is one
  `BEGIN IMMEDIATE` transaction.
- **Default owner is the old engine** at revision 0 for every conversation
  without a record. The old engine opens no flag store unless its
  configuration has an `[engine_flag]` section, so production is unchanged
  until a body is configured for M5.
- **Admission.** Every entry point calls `admit(conversation, receiving
  engine, entry point, kind, dedup, payload)`. *Direct* (accept as always)
  only when the receiving engine owns the conversation, no handover is in
  progress and nothing waits in the journal for it; otherwise the item is
  journaled once per dedup key and the entry point does not accept it.
  Engines take journal items by *claiming* them (cursor and `taken_by` move
  in the same transaction) and accept them under the transport's own dedup
  key, so taking them again after a crash makes no second original.
- **Handover.** `begin` (from now every item is journaled and nobody claims)
  → the outgoing engine's hold → `at_rest` → `writer_yielded` (no evidence:
  aborted, the conversation stays) → `exported` (bundle digest) →
  `positioned` (the outgoing cursor, which cannot move during a handover) →
  `imported` (held, dormant) → `verified` (not clean: aborted) → `flip`:
  one conditional write that succeeds only if owner, revision and position
  are still the expected ones and the handover is still the same one; the
  incoming cursor is set to the position → `release`. A human stop before
  the flip aborts; after it, it belongs to the new owner. A lease past its
  end aborts an orphan (§6.6); a restarted driver aborts or releases what it
  left. Each engine converges on the owner the record names: activate a
  dormant copy it now owns, retire one it gave away (its worker ends, the
  copy stays held until a later import replaces it), release a hold left by
  an aborted handover.
- **Consultation returns cross engines through the journal**: a consultation
  answered on one engine for a conversation that moved is admitted for the
  owner as a return; the owner closes its copy of the consultation with it.
- **Contract 1.1** adds `ProbeResult.writer_yielded`: an adapter that declares
  `external_writer` reports there its evidence that the writer yielded the
  native session. A quiet console is not evidence. (M3's additions take the
  contract to 1.2; all are additions.) The Claude console adapter gives the
  evidence by detaching every client of its console and confirming none is
  attached; its SDK mode has no external writer. Adapters at 1.0 stay
  compatible (the core checks the major only); without the field their
  conversations do not move.
- **Contract 1.3** (review r2) makes `Probe` read-only and moves the yield
  to its own request, `YieldWriter { handover }`, answered by
  `WriterYielded { handover, evidence }`. The core asks it only under the
  handover hold and counts evidence only for the handover it asked. The
  writer stays yielded until the handover ends: the console refuses new
  attachments (a tmux hook), an abort reclaims (`handover: None`), and a new
  worker reclaims when it opens. Rest additionally requires the session's
  worker ended (`end_writer`).
- **Direct admissions** carry an id and are released by it; rest waits for
  every one with no time limit, and an engine releases its own when it
  starts (its earlier handlers can no longer write).
- **A stop is admitted in the flag's own transaction** (`stop_admit`): the
  handover is aborted and the stop admitted together; received by the owner
  it is a direct admission that holds a new handover's rest until applied.
  Synchronous operations (controller calls) take a direct admission or are
  refused (`try_direct`); nothing is admitted directly while an earlier item
  of the conversation is taken and unapplied, and receivers defer a
  conversation's later items after a transient failure (order kept).
- **Cross-session obligations live in the flag store** (review r8): one
  ledger of obligations and their events (stable event ids, the executor's
  own disposition), delivered by the requester's owner of the moment with a
  receipt recorded once; no engine's copy of a conversation holds them, so
  moving either side needs no export of them. An event id names the same
  executable return before and after R2 (review r9): each engine keys
  the requester's return by it, R2 carries it under that key and applies it
  with the receiving engine's own receiver, which finds an existing return
  first and otherwise applies the native checks (a withdrawn request takes
  none: the receipt says suppressed). Both engines classify a result with
  one shared rule. The ledger also holds each obligation's admission epoch
  and its withdrawal (review r10): a stop on either engine withdraws it, the
  old engine reconciles its rows with the ledger both ways, and a receiver
  that finds no existing return suppresses a withdrawn one. Obligations
  enter the ledger when a request is accepted (review r11), and a stop on
  the new core writes its withdrawal before it is confirmed.
- **A journal item's effect and its key are one commit** in the new core
  (`Core::apply_once`): applied once even after a crash between the effect
  and the acknowledgement.
- **The core** gains the engine-side steps (`hold_for_handover`, `rest`,
  `writer_yield`, `export_conversation`, `import_conversation`,
  `verify_conversation`, `activate_conversation`,
  `receive_consultation_return`) and `CoreConfig.id_space`,
  so two cores that exchange conversations never issue the same id.

## Consequences

- The old engine's dependency boundary changes from "none of the new
  crates" to "only `daimon-engine-flag`"; `scripts/core_boundaries.py`
  enforces it.
- Entry points of the old engine that retain their items in its own store
  (session-request instructions, returns, alerts) leave them retained when
  they are journaled and retry them; the retry is accepted only once the old
  engine owns the conversation again and took that journal item itself. An
  item the other engine took stays journaled for good, so it never runs twice.
- The translation between the engines (`crates/daimon-continuity-bridge`)
  uses M1's bundle as the interchange, old to new only. Updates the old engine journals are recorded as
  `journaled` in its own ingress journal, so a restart never marks them
  uncertain; when the old engine takes one back from the flag journal it
  dispatches it as its own.
