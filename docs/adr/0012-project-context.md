# ADR 0012: The project travels with the work

Status: proposed (2026-12-23)

## Context

A conversation, an arbiter it consults and the subagents of either one work on
projects whose rules live in the project's repository. Each of them read those
rules when it remembered to, at whatever revision its checkout had, and lost
them at a compaction. A verdict could be given against a guide that had
changed, and nothing in it said so (#1914, part of #1784).

## Decision

1. **The project is named, never guessed.** A conversation has a current
   project (the `project` tool); a consultation and external work name theirs.
   An unknown name is refused with the known ones. A turn belongs
   to the request it answers: its project is fixed when the request leaves, and
   what comes back brings its own, told apart: in words, and nothing of it goes
   to the harness's subagents.
2. **The project declares its own guide**, in the form of daimon-matrix's
   project contract: `AGENTS.md`, `NORTE.md` and the relative links of
   `NORTE.md`. The host's owner only lists projects.
3. **The entry reads it as text from git objects at one commit.** Nothing is
   checked out, loaded or run: no setting, hook, command, server or script of
   the project. A harness's own loading of project settings stays off.
4. **The core decides when**: right before a turn and when its result comes
   back. No watcher, no timer, no model turn.
5. **A session gets it whole once**, again when its files changed and after a
   compaction. In between it is told the revision.
6. **A result is delivered once and says how its guide stands**: the revision
   it used and `current`, `NOT CURRENT` with the files that changed, or
   `UNVERIFIED` with the reason. Whoever asked decides whether to ask again.
   Commits that touch none of the guide's files change nothing. The wait for
   that comparison has a time limit; past it the result goes out `UNVERIFIED`.
   All work is born with that provenance and nothing that sends works it out:
   deliveries, returns and events cannot be made without one, and one place
   decides what a person is told. What no turn answers for has no revision.
7. **What is not known is said.** A guide whose origin did not answer is
   `UNVERIFIED`; a map nobody wrote is a gap; a harness that does not give its
   subagents the guide is named in the result.
8. **A project's repository is not trusted.** Its text and names never begin a
   line of ours, what it can make us say, keep and fetch is bounded, and what is
   fetched goes to a repository of the entry's own.
9. **The context grants nothing.** It is attributed, comes after the identity
   and the doctrine, and changes no permission, destination or policy.
10. **Every compaction gives the direction back, before the model goes on**
    where the harness can wait, and else with the next prompt: the goal, the
    owner's role and resume files, and the project at its revision of then, as
    pointers and digests with text only where it is short. Each time leaves a
    receipt.

## Rejected

- **Holding a finished result and sending it back to be done again** when its
  guide changed. It was built first and removed in review: the core then
  decides for whoever asked, an interrupted second round can answer what
  nobody worked on, an earlier release that takes over repeats work that was
  done, and reports have to be carried from one round to the next. The issue
  asks that an old result never reads as current, and the line on it does that.

- **Deciding at each output** whether its work was current, from what it
  covered, the commission or the return before. Each review found another output
  that decided wrong.

## Consequences

- A notice that a guide changed can still be missing (accepted by the owner,
  2026-12-23 17:42Z). Deliveries are made in one place and work cannot leave
  there without its provenance, but the code that hands a text over says
  whether it is work or the core's own words, and whether the work ends there.
  Where it says that wrong, the person gets the work without its line, and
  nothing tells them that a line is missing. The turn's record (`GET
  /v1/observe`, its `project`) still has the revision that turn was given and
  how it stood. Review found five such ways out, of more than one cause, and
  they are fixed: authored text passed as the core's words, a cut that dropped
  the line with a project named and another with none, a line too long for one
  message, and an answer recorded for the project of whoever was asked. Another
  one of the kind is accepted, and two are known. Work that asks twice while its
  guide changes, and whose second question leaves in a turn that could not read
  the guide, no longer knows at which revision it began: its last answer goes
  out without `NOT CURRENT`, with its project and its record right. And
  `/pending` quotes the first words of a blocked commission's reason without
  the warning that went with it when it was told. What is not: a turn recorded for a project it
  did not work for, or as current with a guide it was not given.
- A turn about a project starts after a look at its origin (seconds, bounded).
  An origin that is away delays a turn by its bound once a minute, not more.
- Harnesses whose subagents cannot be reached (all but Claude and Codex today)
  say so in every result about a project.
- An earlier release ignores the new fields and drops them where it writes: the
  work goes on there without a project.
