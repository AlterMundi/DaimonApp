# ADR 0004: Answers are addressed from the originals; consultations carry references

Status: accepted (M2, 2026-12-11); the waiting rule is superseded by
[ADR 0007](0007-only-the-consulted-obligation-waits.md)

## Context

F14 and review B3: answers were lost or misaddressed when each path recomputed
its target, and "inherited" obligations left owners ambiguous.

## Decision

- Every original gets its return address, audience and answer obligation at
  reception, with exactly one owner.
- A result is a list of parts, each optionally restricted to an audience. The
  core builds one delivery per destination (surface and conversation), per
  audience and per part, from the originals the turn covers.
- A consultation is an original in the consulted conversation that refers to
  the human original. The consulted side's result closes the consultation and
  becomes a return original of the owner that refers to the human original.
  While a consultation is open, the owner's first-class originals (human
  messages and returns) wait, so the answer that follows covers a correction
  made meanwhile and is delivered once, at the human original's place.
  Interim text of the turn that consulted is delivered as `progress`.
- An arbiter answers once: its turn may not set goals or consult again.

## Consequences

A human writing during a consultation waits for its return (bounded by the
consultation deadline, after which an "expired" return is queued). Stop and
other controls are not originals and are never held.
