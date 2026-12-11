# ADR 0003: Store: one SQLite file of documents and a transactional outbox

Status: accepted (M2, 2026-12-11)

## Context

A.3 needs state changes and their events written together (event outbox,
"transactional before its first consumer"), restart recovery, and bounded
retention (F12).

## Decision

- One SQLite file per core: `docs(kind, id, body)` holds each A.3 object as
  JSON; `outbox(seq, at, body)` holds events; `meta` holds the id counter.
- Every core operation changes the in-memory state, then commits the changed
  documents and their events in one transaction before any effect reaches an
  adapter. A failed operation reloads the state from the store.
- The outbox is bounded by age and row count; contractual history (originals,
  attempts, deliveries) is never deleted by the core and is reported against
  a storage budget (`Store::contractual_bytes`).

## Consequences

The schema is generic, so a new object needs no migration; queries are done
in memory, which fits one body's conversations. If a body outgrows that, the
store gets indexes per kind behind the same API.
