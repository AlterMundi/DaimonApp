# ADR 0011: Work handed over is a commission: one record until it is closed

Status: proposed (2026-12-22)

## Context

A daimon hands work to other conversations and to workers it starts. Three
things ended that in silence. A worker's end woke nobody unless a goal
waited for that one file. An answer ("not yet, tests running") closed the
consultation it answered, so the verdict had nowhere to come back to. And
"finished" had three spellings (the `<daimon-result>` declaration, the
ledger's `final_unconfirmed`, and words). The human found out by asking.

## Decision

1. **The consultation is the record.** `Consultation.commission` (optional)
   holds the state, the reports, the results given, the checks made and, for
   external work, what marks its end. A worker is a consultation of the
   conversation with itself. No engine and no store beside it. On the side of
   an executor served by another entry, the request's original holds the
   same record.
2. **One meaning.** `report {commission, state, text}` with `progress`,
   `done`, `blocked` or `declined`. Only `done` and `declined` close. The
   declaration and the ledger's kinds are translated to it where they come in.
   There is no `accepted`: whoever asked reopens a closed one by a later
   `follow` (not built yet; the record keeps every report and result, so it
   can).
3. **One wait.** The goal's wait and the conversation's are the same `Wait`,
   read by the same checker (ADR 0010, point 8).
4. **One end.** A CLI worker (a mark), a task of Claude, a subagent of Codex
   and another conversation's answer all come back as a result of a
   commission, by the same queue.
5. **A date, not a timer.** The consultation's deadline is its next check,
   read by the core's one clock. Checks double their distance and are counted
   for the commission's life; at the limit it is `blocked`, shown to the
   human and left. An unread check, or a worker of the executor for the same
   commission, puts the check off without counting it.
6. **Workers count for the brake.** A worker registered, or a wait opened with
   no goal, by the turn that takes the end of another counts as a continuation
   does. Nothing here resets the
   brake's counts.
7. **The human sees, and is not asked.** Blocked commissions are shown at the
   owner's home by the notice path there is today; `tell_human` (#1867)
   takes it over when it lands. What a private consultation said is not
   repeated there.
8. **Authority.** Registering work needs none. Its end carries what the turn
   that registered it had. A Stop of the human revokes it as it does a
   consultation's; a goal that changed meanwhile does not.

9. **Each execution and each result has an identity.** A task of the harness
   is its id, not its description; a result is one id for good, given at its
   birth and carried by every package, and it is taken in only where it is not
   there yet; an answer is tied to the question it answers; the executor is the
   conversation that took the question. A result counts as delivered only on
   evidence that names it.

## Consequences

- An answer without a report leaves the commission open. An executor that
  never reports costs three reminders, not an unbounded loop.
- Every state has an exit its owner can take alone
  (`docs/core-rewrite-entry.md`, "Commissions and their ways out", which also
  says what a rollback does).
