# ADR 0002: Adapter contract v1: typed JSON lines over standard I/O

Status: accepted (M2, 2026-12-11)

## Context

A.3 asks for one adapter contract for every harness, routed by declared
capabilities, typed and versioned (§7.3, §7.7), usable by non-Rust adapters.

## Decision

- An adapter is a process. It writes its descriptor first, then reads
  `Request` frames on standard input and writes `AdapterEvent` frames on
  standard output, one JSON object per line.
- The types live in `daimon_core::contract`; the JSON Schema
  (`crates/daimon-core/schema/adapter-contract.json`) is generated from them and
  a test fails when it is stale.
- Version 1.0. The core refuses a different major; minor additions are
  compatible. Breaking changes need an ADR and a migration note.
- One worker process per session. An adapter without native interrupt
  declares the proven equivalent (`end_worker`): the core ends that session's
  worker, which touches no other session.
- Everything the adapter needs (routes, placeholders, identity) arrives in
  `open`; the core starts workers with an empty environment (F16).
- Submit is two-phase (`prepare` / `prepared` / `commit`); exposure is recorded
  durably before `commit` and before a steer is offered.
- Late evidence after a restart arrives in `opened.recovered`, attached to the
  same attempt and turn ids.

## Consequences

Production adapters (M3) wrap their harness behind this process boundary.
Errors and refusals are typed enums, never matched as text.
