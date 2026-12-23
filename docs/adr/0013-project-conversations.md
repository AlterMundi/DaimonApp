# ADR 0013: Whoever is asked about many projects has a conversation for each

Status: proposed (2026-12-23)

## Context

An arbiter is asked about every project of its host in one native session. Each
project's history pushes the others' out at the next compaction, one long
ruling keeps the rest waiting, and what was decided before lives only in that
session's memory (#1784).

## Decision

1. **One being, one address, a session per project.** The core gives a request
   that names a project to a child conversation of the one asked. Nobody
   addresses it and nothing outside knows it: requests and answers are the
   parent's.
2. **The children share their parent's limits.** The turns at once, the loop
   brake and the account's quota are counted together, and a Stop, a hold, a
   handover and a harness change are of all of them.
3. **The record is the core's, the notes are the arbiter's.** Each request,
   answer and person's word about a project is written down in the operation
   that gives the result. The arbiter keeps its notes beside them and cannot
   change the record.
4. **The files are a projection.** They are for people and for the other
   arbiters. A failed write holds no ruling back.
5. **People write to the main conversation**, which stays free while the
   projects work. It passes their words on literally. A private message is not
   passed on: the main one answers it with the project's guide.
6. **Every state has a way out the arbiter can take itself**: work a project in
   the main conversation, give it back, or renew its session.

## Rejected

- **An entry per project.** It would need an address, a surface and a service
  for each, and somebody to make them.
- **One session with the dossiers as files.** Rulings about two projects would
  still wait for each other, and mix in one context.
- **The dossier as files the arbiter writes.** A ruling given and not written
  down is lost, and nothing would say so.

## Consequences

- A project's first request opens a native session: its worker starts for the
  work and may be stopped at rest.
- An earlier release does not see these conversations. `rollback-check` refuses
  while something is open in one, and names how to leave it.
- Whether a conversation keeps one per project is its owner's setting; without
  it nothing changes.
