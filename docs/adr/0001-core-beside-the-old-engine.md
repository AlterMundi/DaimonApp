# ADR 0001: The core is its own crate beside the old engine

Status: accepted (M2, 2026-12-11). Amended on 2027-01-01 by the cut: every
conversation is on the core and the old engine is gone. The root crate is the
Gateway (reception, app, Matrix, attention), and it depends on
`daimon-engine-flag` and the small crates it shares with the entry, never on the
core itself.

## Context

The core rewrite (docs/core-spec.md) moves conversations one at a time from
the old engine to a new one (M4, M5). Until then the new code must be built,
tested and reviewed without changing what production builds and runs (§0).

## Decision

- The core is the crate `daimon-core` (`crates/daimon-core`) with a documented
  public API (`#![deny(missing_docs)]`, `#![forbid(unsafe_code)]`, clippy
  pedantic). Adapters, the test entry and the conformance suite are separate
  crates that depend only on it.
- The repository root becomes a Cargo workspace whose **default member is the
  old engine only**: every existing build, test and release command keeps
  building exactly what it built before. New crates are built with `-p`.
- The old engine depends on none of the new crates; `scripts/core_boundaries.py`
  fails CI if it does.

## Consequences

A Cargo project checked out *inside* a DaimonApp tree now finds the workspace
root above it. The repositories CI checks out there (`.alerts-core`,
`.home-core`, `.holodeck`, `.matrix-sdk*`) are listed in `workspace.exclude`;
any other nested Cargo project needs the same entry (or its own empty
`[workspace]`).

One lock file serves both engines. A dependency upgrade wanted by the new
crates changes the old engine's build too, so such upgrades land in their own
pull requests (see deny.toml's ignored advisories).
