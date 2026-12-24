# R2: Move a conversation to the new engine

Core plan [§5.1 R2](../core-spec.md), as amended by review B1; mechanism in
[ADR 0008](../adr/0008-engine-flag-and-handover-journal.md). This is the
only supported way to change which engine serves a conversation. The way
back is [R3](core-rollback-conversation.md).

Start conditions (§0): every item of the agreements ledger done and verified
live, the body on the shared Claude pool, no open P0 incident on the
conversation or its body. The conversation is opted in to the flag in the
running Gateway (`[engine_flag] topics = ["CHAT:THREAD"]`): without an owner
record, a handover or an opt-in the flag is inert for a conversation (no
admission lease, no ledger mirroring, no reconciliation; M5 finding 5), so a
direct admission granted just before `begin` would not hold the rest of a
conversation that was not opted in. Record the move in one line of the move
record.

## Parts

- **Flag store**: the SQLite file named by both engines' configuration
  (`[engine_flag] store` for the old engine, `flag.store` for the new one).
- **Driver**: the `daimon-engine-flag STORE ...` command for the flag steps;
  the engines' handover operations for the engine steps (in the test entry:
  `/v1/handover/{hold,rest,probe,export,import,verify}`). The production
  entry (`daimon-entry`) takes the new core's steps itself: started held
  with `handover.bundle` naming the M1 bundle, it does steps 7-10 once
  step 6 is recorded (docs/core-rewrite-entry.md, "Handover").
- **Key**: the conversation as both engines name it: `CHAT:THREAD` of its
  Telegram topic.

## Steps

Each step is recorded in the flag store before the next one may be taken; a
step taken out of order is refused.

1. **Begin.** `daimon-engine-flag STORE begin KEY new 600000 REPORT`. REPORT
   is the conversation's acceptance report for this release
   ([The gate of a move](../ecosystem-capability-catalog.md#the-gate-of-a-move));
   without it, or with a row the conversation uses and would lose, the command
   refuses, names the rows and says how to clear each. From this
   instant every ingress item of the conversation, on every entry point of
   either engine, goes to the durable ingress journal; neither engine accepts
   an original except from it. Note the handover `id`. Renew the lease
   (`renew ID 600000`) if a step takes long; an expired lease aborts.
2. **Hold**. What it guarantees differs by direction.
   - **From the new core:** a core hold. No new turn starts and native goal continuation is refused.
   - **From the old engine:** every input is journaled from step 1, but the old engine cannot hold a native goal that continues by itself. Pause the conversation's goal *before* step 1, and resume it on the new engine after step 10.

   Place the hold on the outgoing engine, naming the handover
   (`hold {conversation, handover: ID}`). No new turn starts; native goal
   continuation is suppressed; a running turn finishes first (C5).
3. **Rest and one writer.** On the new core, wait until `rest` shows the
   conversation quiet under the hold: no running turn, nothing submitting,
   no delivery in flight. Then ask the external writer to yield for this
   handover (`yield-writer` with the handover id; contract 1.3: a console
   detaches its clients and refuses new attachments until the handover
   ends; a health probe never does this) and call `end-writer`. It takes
   the evidence given for this handover and ends the session's worker, so
   no writer of the native session is left on the outgoing side. Without
   evidence it is refused and the worker stays. `rest.at_rest` is true only
   once the worker is gone. A restart under the hold does not bring the
   worker back; an aborted handover does (`release`: holds released, the
   writer reclaimed, people may attach again).
   On the old engine: no native turn running (the old engine writes the
   native session only inside a turn) and no active goal.
   Then `at-rest ID`. It is refused in two cases; wait and retry:
   - while a direct admission granted before step 1 is unreleased (its handler is still running; no time limit: a handler that never finishes keeps the conversation where it is until the lease aborts the handover, and a restarted engine releases what its earlier process held);
   - while the outgoing engine has reserved journal items it has not applied.
4. **External writer.** Record the evidence `end-writer` returned:
   - `not_declared`: `writer ID not-declared`;
   - `yielded` with evidence: `writer ID 'EVIDENCE'`;
   - refused (no evidence): `writer ID none`. The handover is aborted and
     the conversation **stays** on its engine, with its worker back. A quiet
     console is not evidence.
5. **Export** from the outgoing engine; `exported ID DIGEST` with the
   bundle's digest. From the old engine: `telecodex continuity export --config
   CONFIG --topic KEY --out BASE.json.gz --native-goals READS.json` (R1), with the adapter's read of the native goal: the translation refuses a native goal nobody read, and one observed without a Gateway goal row (M1 carries only its objective's digest); keep `BASE.json.gz`, R3 completes
   it. Before it, `telecodex continuity prepare-r2 --config CONFIG --topic KEY`
   brings the topic's open session requests into the engine flag ledger by
   id, so a stop on the new engine finds them (review r11); it refuses a
   topic not opted in or without this handover in progress. The export
   itself only reads (M5 review r1). Translate it for the new core: `daimon-continuity-bridge to-core
   BASE.json.gz KEY HARNESS BEING EMBODIMENT > CORE.json` (the harness is named
   by the operator, never taken from a default).
6. **Position.** `positioned ID` records the journal position up to which the
   outgoing engine received items. Anything after it is never seen by the
   outgoing engine.
7. **Import** `CORE.json` into the incoming engine (held: nothing runs there
   yet); `imported ID`. An import that would reuse an id of another conversation is
   refused: stop here, abort (`abort ID REASON`) and report.
8. **Verify** on the incoming engine against the bundle, and against the
   expected result built from the conversation's originals (each original
   once, with its text and outcome). Clean:
   `verified ID clean`. Not clean: `verified ID discrepancies` aborts; the
   conversation stays.
9. **Flip.** `flip ID`: owner and session revision change in one
   conditional write, which succeeds only if owner, revision and journal
   position are still the expected ones and the handover was not aborted.
   On `Conflict` or `NoHandover` nothing changed: start again from step 1.
10. **Release.** `release ID`. The incoming engine activates the
    conversation and takes the journal from the recorded position; the
    outgoing engine retires its copy (its worker ends; the copy stays
    dormant).
11. **Live exchange** (§2): the human writes, the daimon answers in the same
    thread remembering the previous turns, and the human can stop it and
    see it stop.
12. **Its memory.** Add the conversation to the daimon's memory harvest, from
    this first day ([how](core-rewrite-switch-on.md#4d-its-memory-the-harvest-from-its-first-day-1828)).

## Stops and crashes

- **A human stop at any point before step 9** aborts the handover
  (`/stop` on any entry point goes to the flag first). The conversation
  stays where it was, stopped; the outgoing engine releases its hold and
  takes what was journaled meanwhile. After step 9 the stop belongs to the
  new owner.
- **A crash at any point** leaves exactly one owner: the one the owner record
  names. A restarted driver runs `daimon-engine-flag STORE recover`: a
  handover that had not flipped is aborted, one that had is released. A
  crashed engine restarts, takes again the journal items it claimed (their
  dedup keys make that harmless) and converges on the owner record.
- **Check** `owner KEY`, `handover KEY` and `history KEY` at any time.

## Verified by

`tests/core_journeys/j_flip.py` (M4 gate): the move with a queued original,
an active goal and a retained return, a human message and a late return at
the flip, the outgoing process crashing just before it and the incoming one
just after it; a stop during the handover; J16 with a flip at the
correction. `cargo test -p daimon-engine-flag` covers every step's stop, a
crash on each side of the flip, stale drivers, expired leases and arbitrary
interleavings.
