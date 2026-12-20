# R3: Roll back a conversation to the old engine

Core plan [§5.1 R3](../core-spec.md); mechanism in
[ADR 0008](../adr/0008-engine-flag-and-handover-journal.md). The same
procedure as [R2](core-move-conversation.md) in the other direction. Used
when an incident on a moved conversation is in a class the new engine claims
to remove, or a new class (§2.1 M5), until a fix and its regression test
land.

## Steps

1. **Begin**: `daimon-engine-flag STORE begin KEY old 600000`. Every ingress
   item is journaled from now on.
2. **Hold** on the engine that owns the conversation now (the new one),
   naming the handover.
   The production entry (`daimon-entry`) takes steps 2-6 by itself once
   step 1 is recorded: wait until `handover KEY` shows `positioned`; its
   export is `DIR/handover/ID.core.json` (the flag's recorded digest). After
   step 9 it retires its copy and ends.
3. **Rest and one writer**, exactly as in R2 step 3 (`end-writer` on the new core ends its worker once the evidence is taken), then `at-rest ID`.
4. **External writer** evidence, exactly as in R2 step 4; without it the
   conversation stays on the new engine.
5. **Export** from the engine that owns it now, **including everything it
   accepted after the flip**; `exported ID DIGEST`.
6. **Position**: `positioned ID` (the new engine's cursor).
7. **Translate and import** into the old engine: `daimon-continuity-bridge
   to-old CORE.json BASE.json.gz BACK.json.gz` completes the bundle the old
   engine exported at R2 with what the new engine accepted and answered, and
   prints the originals still queued there, Telegram (`carry`) and web
   (`carry_web`): only originals proven never sent, and none when the
   human stopped the conversation (they stay `stop_held`). One exposed to
   the harness, or answered with nothing for its audience, stays open
   (`undetermined`, web `uncertain`) and is never run again; an unknown
   phase, a core bundle of another conversation or one whose digest does not
   match stops the translation before any bundle exists. Journal each of these
   for the old engine: `daimon-engine-flag STORE admit KEY new telegram human
   carry:tg:N 'UPDATE'`, and each web one for its web entry: `daimon-engine-flag
   STORE admit KEY new web human carry:web:ID '{"submit": SUBMIT}'`. Then each
   instruction in `carry_instructions` (never sent to the new engine's harness) with
   `... carry:instruction:ID '{"carry_instruction": ID}'` (the old engine runs
   it under its own id; an entry `cross:EVENT` is a cross-session return the
   import admits under that event id, run once the same way). Then `telecodex continuity import BACK.json.gz --config
   CONFIG` (the old engine's own profile: its store, its interaction routes and
   its engine flag, so a portable session's return is admitted on its
   route and a withdrawal recorded in the ledger is honoured) writes it into the live store and reads every carried row back. It
   must report `ok`; that includes the stay's history being prepared for
   the old native session (`history`): a Claude topic gets a seed of origin
   `engine_history` (context for the same native session, never a renewal of
   it), any other harness a block bound to the turn it is attached to and
   consumed when that turn completes. A retry is accepted only when it is the
   same history (handover, session, digest); the same history imported under
   another handover resolves to the existing seed or row and that link is
   stored. Success is reported only after a read-back by the returned id
   (session, digest, origin, state): a consumed seed returns its receipt, a
   withdrawn one stops the handover; if another continuity seed is
   pending for the topic the import fails, both are kept (this history as
   `blocked`) and the owner does not change. The person's shared row (`users`: role and permission)
   is referenced, never replaced, so a change made meanwhile stays. Each
   cross-session return the conversation received on the new engine
   (`cross_returns`) is applied with the old engine's own receiver under its
   event id, and the read-back resolves it. Then
   `imported ID`.
8. **Verify** against the bundle; `verified ID clean` (or abort).
9. **Flip back**: `flip ID` (the conditional write; the revision increments
   again).
10. **Release**: `release ID`. The old engine takes the journal from the
    recorded position; items the new engine took before the position stay
    journaled for good, so the old engine never runs them a second time,
    including retained instructions and returns of its own store that the
    new engine already served.
11. **Live exchange** (§2). The old engine resumes its own native session
    from before the move; the turns the new engine served (the history the
    import added) reach that session once, as attributed history, before the
    next turn's input (C3 on the way back, M5 reviews r1-r3).

Stops and crashes behave as in R2: a stop before the flip leaves the
conversation on the new engine; a crash leaves the owner the record names;
`recover` aborts or releases what a crashed driver left.

## Verified by

`tests/core_journeys/j_flip_old.py` moves a conversation of the real old engine (release build) to the new core and back. It covers a human message at each flip, a late return on the way there, and a crash on each side of each flip. The gaps in what the translation carries are listed in [the M4 gate record](../core-m4-gate.md#gaps-and-limits).
