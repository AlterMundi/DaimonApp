# ADR 0009: Production adapters share a kit; native fixture harnesses stand in for harnesses

Status: accepted (M3, 2026-12-11)

## Context

M3 puts the harnesses in use behind the contract (core-spec §5, A.3, A.4):
Claude (one adapter with modes, including the console's stop hook), Codex,
and the ACP family the M0 inventory names (Antigravity, Goose, Qwen, Muse and
MiniMax, only on ITACA). Each must pass the conformance suite for its declared
profile, the M3 gate of §2.1 on its route, and hold its size budget (A.5).
The suite speaks the `[fixture:...]` directive vocabulary, which a real model
cannot act out.

## Decision

1. **One kit, thin adapters.** `adapters/kit` (`daimon-adapter-kit`) runs the
   contract once: two-phase submit (nothing reaches the harness before
   `commit`), steers acknowledged by the harness's own echo, interrupts, the
   adapter's journal of each native session (late evidence after a restart),
   the controller tools as an MCP helper, and the stop hook. Each adapter is a
   `Backend` that translates its native protocol into normalized events.
   The adapters depend only on `daimon-core` and the kit
   (`scripts/core_boundaries.py`).
2. **Before every native continuation the adapter asks the core.** At the end
   of a native turn with a goal active, the adapter writes the turn's outcome
   first, then sends `continuation_request` with the goal revision the
   harness last worked under, and holds the hook until the core decides. The
   brake on repetition stays in the adapter and never completes the goal:
   after two equal continuation answers in a row with no tool run (the count
   of continuations is the core's, #1636) it stops asking for that revision and reports `continuation_braked`; the
   core records the brake on the revision and keeps the goal. Claude's Stop hook is that point: a control callback in SDK mode,
   a command hook through the bridge socket in console mode. Codex and the
   ACP agents declare no native goal. Codex declares one: the core's goal is
   mirrored into the thread's native goal held `paused`, so Codex's own
   goal runner never starts a turn; the thread going idle after a turn is
   the point where the adapter asks the core, and a granted continuation is
   started with `turn/start`. Codex 0.177.4 and 0.178.0 report that idle
   status before the turn's own end; the adapter asks once, after the end,
   whichever comes first. They interrupt a running turn when their input
   closes, so it stays open until the turn ended (point 9). They refuse an MCP tool that would need an approval under
   `never`, so the controller tools carry annotations saying they touch only
   the core's own records (#1633). A native turn nobody started is interrupted
   at once and the goal paused again; the model completing or replacing its
   goal natively becomes the session's controller call.
3. **Claude, one adapter, two modes.** `sdk` drives Claude Code over
   stream-JSON (`--replay-user-messages` echoes are the acceptance receipt,
   `interrupt` is a control request, the turn ends at the model's
   `end_turn`). `console` runs the interactive console in its own tmux
   server, which outlives a worker: input is pasted, the transcript is
   followed, hooks reach the adapter through the bridge socket, start-up
   confirmations (folder trust, bypass mode) are accepted, and someone typing
   into the console is reported as an attributed original
   (`external_writer`). A console outlives a worker that crashed: its turn is
   awaited (`recover-wait-ms`) and then reported by the next worker.
4. **Codex behind the contract** (goal handling in point 2): one `codex app-server` per session over
   standard I/O; `thread/start` or `thread/resume`, `turn/start`,
   `turn/steer` (held until the native turn id is known, declined once the
   turn ended; its answer, matched by attempt, is what credits it, never the
   echoed text), `turn/interrupt`,
   `thread/read` for evidence, the MCP helper in the thread configuration.
5. **One ACP adapter for the family**: the profile names the agent, the
   command is configuration. ACP has no instruction channel, so the standing
   identity leads the first prompt of each native session. MiniMax Code
   steers through its `mcode/session/steer` extension; the others declare no
   steer.
6. **Native fixture harnesses** (`tests/native_fixtures`) stand in for the
   harnesses in CI: a fake Claude Code (stream-JSON and the console in tmux),
   a fake Codex app-server and a fake ACP agent. Each acts out the directives
   in its own native protocol, so the suite checks the real adapter's
   translation. The worker-crash directives (`crash_before_commit_once`,
   `crash_after_accept_once`) are about the adapter process itself; the kit
   honours them only with `--test-faults`.
7. **Nothing ambient** (F16): the harness gets exactly the environment given
   with `--env`; helpers the harness launches (MCP server, hooks) find the
   adapter only through the socket path and placeholders in their own
   arguments.
8. **One list of extra MCP servers** (#1630): the owner's, read by the kit with
   its custody checks; an adapter only writes it in its harness's format. A
   profile whose harness may also start servers of its own refuses the list
   ([core-rewrite-entry](../core-rewrite-entry.md)).
9. **The worker that holds a session's lock owns its live turn, also when the
   core restarts** (#1633, `adapters/kit/src/driver/owner.rs`). It is the one
   process that holds the harness's input, sees the turn end and can write its
   outcome, in every adapter; another owner would need to take over pipes it
   does not have. So the host leaves a worker with a running turn alone, the
   worker keeps the turn until its outcome is in the journal, and then it
   leaves. The next worker waits for the lock; meanwhile it tells the core
   that the turn shows work, so the silence deadline stands for it, and it
   passes a Stop or a deadline on through the socket the lock file names, for
   that session and turn only. A harness that does not stop in 4 s is ended by
   its owner. An owner that does not answer is ended by the next worker with
   everything below it: that exact process (number, start time and boot), seen
   to end. So is a harness that outlived its worker. The core says "Stopped"
   only when the next worker opened the session, or reports the outcome.
   With no core for 30 min and nothing from the harness, the turn is stopped.
   While its core is away, the session's controller calls are refused at once.

   A service manager that kills the whole control group cuts the turn anyway:
   a unit of the new core needs `KillMode=process`, or a stop only when no turn
   runs.

## Consequences

- Each adapter's own code is well within its budget; the kit is reported as
  its own part (shared, about 1,700 lines) instead of being copied into three
  adapters (§7.2).
- The fixture harnesses are test code; the live behaviour of each real
  harness is checked separately and recorded in the M3 gate record.
- The adapters exposed three core faults the reference adapter's timing never
  produced; each has a regression test (`crates/daimon-core/tests/m3_findings.rs`)
  and contract 1.1 adds the refused workspace to `relocate_failed`.
- A quota refusal the harness proves before any work, after the prompt was
  written, is `refused_before_work` with the attempt declined; the suite
  accepts it beside the reference's refusal at prepare.
