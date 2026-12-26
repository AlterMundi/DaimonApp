# Architecture decision records

Decisions of the new core (docs/core-spec.md §7.6). Superseded records stay,
marked superseded.

| ADR | Decision | Status |
|---|---|---|
| [0001](0001-core-beside-the-old-engine.md) | The core is its own crate beside the old engine | accepted |
| [0002](0002-adapter-contract-v1.md) | Adapter contract v1: typed JSON lines over standard I/O | accepted |
| [0003](0003-store-documents-and-outbox.md) | Store: SQLite documents and a transactional outbox | accepted |
| [0004](0004-answers-from-originals.md) | Answers are addressed from the originals; consultations carry references | accepted; waiting rule superseded by 0007 |
| [0005](0005-reference-adapter.md) | The reference adapter is a Rust process with a fixture backend | accepted |
| [0006](0006-plan-decisions.md) | Decisions the core plan already makes | accepted |
| [0007](0007-only-the-consulted-obligation-waits.md) | Only the consulted obligation waits for a consultation | accepted |
| [0008](0008-engine-flag-and-handover-journal.md) | One engine flag, one ingress journal, one conditional write (M4) | accepted |
| [0009](0009-production-adapters.md) | Production adapters share a kit; native fixture harnesses stand in for harnesses | accepted |
| [0010](0010-goal-waiting.md) | A goal waits as a state; deterministic events wake it | proposed |
| [0011](0011-commissions.md) | Work handed over is a commission: one record until it is closed | proposed |
| [0012](0012-project-context.md) | The project travels with the work: its guide, at one commit, is given and checked by the core | proposed |
| [0013](0013-project-conversations.md) | A conversation has one project or none, and keeps another conversation for each one it is asked about | proposed |
