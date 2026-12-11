# ADR 0007: Only the consulted obligation waits for a consultation

Status: accepted (M2 review, 2026-12-11); supersedes the waiting rule of
ADR 0004

## Context

ADR 0004 made every human original of a conversation wait while one of its
consultations was open, so that the answer covered a correction made
meanwhile. The M2 review (SabioAstra, PR #1533) found that this blocks
unrelated human messages: a human who opens another subject, or needs to
correct the course of the running work, waits for the arbiter.

## Decision

- The wait belongs to the obligation the consultation was made for: that
  original is `awaiting_consultation` and is answered by the turn that takes
  the consultation's return, once, at its own place.
- Every other human original is queued and steered as usual: a correction
  is offered to the running turn, another original gets its own turn.
- Each part of the consulted result keeps its audience; the return carries
  only the parts authorized for the consulted original's audience
  (review M2-3).

## Consequences

A correction sent while an arbiter works is answered on its own; the owner's
native session still remembers it when the return arrives. J4
(`pending_consultation_does_not_block`), J16 and the core test
`consultation_has_one_owner` hold the rule.
