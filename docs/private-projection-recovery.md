# Private projection owner recovery

Use the paired entry's local owner socket:

- `owner-action projection status` reads the active slot and the bounded
  `supersessions` history. Neither retained inputs nor adapter bindings are
  returned.
- `owner-action projection inspect INVOCATION` inspects the exact retained
  snapshot through its original fixed reader. It never publishes.
- `owner-action projection supersede INVOCATION` can retire an expired,
  unconfirmed attempt. The fixed reader compares a newer, stable snapshot
  without publishing it. A matching served artifact is evidence only of
  what is served, not of which attempt published it. An explicit mismatch
  leaves the retired attempt unconfirmed. A missing result or failed read
  does not retire the attempt.

Supersession retains the evidence and the original outcome transactionally.
The legacy record and its evidence are left in place. Each new entry uses
its exact invocation as a storage key; evidence is never overwritten.
The history is bounded to 16 supersessions per paired session and the
existing receipt size limit. At capacity the operation fails closed without
deleting history. Replays of earlier returns and superseded inputs remain
blocked. A later eligible Reports return can supply a fresh snapshot, and
uses the ordinary publication and readback route.
