# ADR 0005: The reference adapter is a Rust process with a fixture backend

Status: accepted (M2, 2026-12-11)

## Context

A.4 asks for a minimal reference harness over the existing ACP worker path,
with a deterministic fixture backend, before any production adapter is
written; Freehand over ACP may come later as a real backend.

## Decision

- `adapters/reference` is written in Rust against `daimon_core::contract`, so
  the contract's types are exercised by a real implementation first. It has a
  backend boundary; the fixture backend is the only one in M2.
- The fixture backend keeps a native record per native session (what it
  received, each turn's acknowledgements and outcome), behaves like a harness
  across restarts (finishes a running turn when its input closes) and is
  scripted by `[fixture:...]` directives.
- An ACP backend (Freehand) is deferred: it needs a contained body and one
  provider account, outside the gates (A.4).

## Consequences

"Over the existing ACP worker path" is not taken literally in M2; the
directive vocabulary becomes the contract between the conformance suite and
any adapter's fixture harness (R4).
