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
   An unknown name is refused with the known ones.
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
6. **A result whose guide changed goes back once per change** to be reassessed,
   at most twice, and is then delivered marked not current. Commits that touch
   none of the guide's files change nothing.
7. **What is not known is said.** A guide whose origin did not answer is
   `UNVERIFIED`; a map nobody wrote is a gap; a harness that does not give its
   subagents the guide is named in the result.
8. **The context grants nothing.** It is attributed, comes after the identity
   and the doctrine, and changes no permission, destination or policy.

## Consequences

- A turn about a project starts after a look at its origin (seconds, bounded).
  An origin that is away delays a turn by its bound once a minute, not more.
- Harnesses whose subagents cannot be reached (all but Claude and Codex today)
  say so in every result about a project.
- An earlier release ignores the new fields and drops them where it writes: the
  work goes on there without a project.
