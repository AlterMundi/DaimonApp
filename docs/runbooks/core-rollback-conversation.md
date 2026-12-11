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
3. **Rest**, then `at-rest ID`.
4. **External writer** evidence, exactly as in R2 step 4; without it the
   conversation stays on the new engine.
5. **Export** from the engine that owns it now, **including everything it
   accepted after the flip**; `exported ID DIGEST`.
6. **Position**: `positioned ID` (the new engine's cursor).
7. **Import** into the old engine (held); `imported ID`.
8. **Verify** against the bundle; `verified ID clean` (or abort).
9. **Flip back**: `flip ID` (the conditional write; the revision increments
   again).
10. **Release**: `release ID`. The old engine takes the journal from the
    recorded position; items the new engine took before the position stay
    journaled for good, so the old engine never runs them a second time,
    including retained instructions and returns of its own store that the
    new engine already served.
11. **Live exchange** (§2).

Stops and crashes behave as in R2: a stop before the flip leaves the
conversation on the new engine; a crash leaves the owner the record names;
`recover` aborts or releases what a crashed driver left.

## Current limit

The import of a bundle into the old engine (translation of the new core's
documents into the old engine's tables) is not written yet (ADR 0008,
Consequences). Until it is, R3 is exercised between two engines of the new
core (`tests/core_journeys/j_flip.py`, the way back of the flip journey),
and no real conversation is moved (§0).
