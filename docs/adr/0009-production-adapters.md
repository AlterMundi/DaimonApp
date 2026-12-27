# ADR 0009: Production adapters share a kit; native fixture harnesses stand in for harnesses

Status: accepted (M3, 2026-12-11)

## Context

M3 puts the harnesses in use behind the contract (core-spec §5, A.3, A.4):
Claude (one adapter with two profiles), Codex,
and the ACP family the M0 inventory names (Antigravity, Goose, Qwen, Muse and
MiniMax, only on ITACA). Each must pass the conformance suite for its declared
profile, the M3 gate of §2.1 on its route, and hold its size budget (A.5).
The suite speaks the `[fixture:...]` directive vocabulary, which a real model
cannot act out.

## Decision

1. **One kit, thin adapters.** `adapters/kit` (`daimon-adapter-kit`) runs the
   contract once: two-phase submit (nothing reaches the harness before
   `commit`), steers acknowledged by the harness's own answer, interrupts, the
   adapter's journal of each native session (late evidence after a restart, on
   the disk before the harness gets what it names),
   the controller tools as an MCP helper, and the stop hook. Each adapter is a
   `Backend` that translates its native protocol into normalized events.
   Only an answer that names the attempt proves that a steer was received, never
   an equal text in an echo or in the harness's history (#1721). From the
   durable record of the send until that answer, the end of the worker leaves it
   uncertain: told once, never sent again. The record comes before the native
   write, so a steer that never went out can be told as uncertain too; that is
   kept on purpose, as the other order could send one twice. For Claude (2.1.346) that can be most of a turn: it
   takes a steer in, and replays it, with the next tool result or once the turn
   is over. Codex and Muse answer the request itself. A steer that comes before
   the harness took the prompt waits in the kit, which the journal does not
   say: a worker that ends then never gave it, and it waits its turn again.
   The adapters depend only on `daimon-core` and the kit
   (`scripts/core_boundaries.py`).
2. **Before every native continuation the adapter asks the core.** At the end
   of a native turn with a goal active, the adapter writes the turn's outcome
   first, then sends `continuation_request` with the goal revision the
   harness last worked under, and holds the hook until the core decides. The
   adapter has no brake of its own: it says with each outcome whether a tool
   ran, and the core pauses the goal, never completes it (#1636). Claude's Stop hook is that point, a control callback. Codex and the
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
   stream-JSON. Every message carries an identity of its own; its
   `--replay-user-messages` echo, matched by that identity, is the
   acceptance receipt. `interrupt` is a control request that also cancels
   what Claude still has queued, and names it. A steer is written only to a
   Claude that declared it can do that (`interrupt_cancel_queued_v1`), and
   one that keeps a message all the same is terminated. The turn ends at its result,
   or at its Stop hook when a goal may continue; a subagent's frames and the
   drafts decide neither. The text its end gives is delivered unless its
   last message said the same. `agent-sdk` (#1628) reads the same frames from the
   official Agent SDK, run by a Node bridge in standard mode: Claude Code's
   own policy decides every permission, a Stop that cannot be proven
   terminates Claude before it is reported, and the end of the bridge or of
   the adapter takes Claude and its tools with it: the bridge runs under a
   supervisor (`--supervise`, Linux only) that is the child subreaper of all
   of them before any exists, and whose own end, the one the adapter sees,
   comes when none is left. Both take the account of each turn from the
   owner's pool of seats where one is configured: the old engine's own broker
   decides (`pool.rs`), so there is one set of rules and one state, and the
   core knows no accounts (#1628). The profile `console` (Claude Code in tmux) was removed: the Agent SDK is
   the one way for Claude (#1628) and no conversation of the new core used it.
   It is last in commit `1ad13562` (#1722).
4. **Codex behind the contract** (goal handling in point 2): one `codex app-server` per session over
   standard I/O; `thread/start` or `thread/resume`, `turn/start`,
   `turn/steer` (declined once the turn ended; its answer, matched by
   attempt, is what credits it), `turn/interrupt`,
   the MCP helper in the thread configuration.
5. **One ACP adapter for the family**: the profile names the agent, the
   command is configuration. ACP has no instruction channel, so the standing
   identity leads the first prompt of each native session. None
   steers. agy 1.6.0 takes a `session/prompt` written while one runs into
   the running work, ending the running one at once with `end_turn` and
   nothing more; but that end is the same as an empty end of its own, and a
   cancelled answer to the later prompt says nothing of a Stop. With no
   evidence that names the steer, a message written while agy works waits
   for the next turn (#1758 review). From contract 1.11 that turn comes at
   once: the core asks the running one to end at rest, and the adapter sends
   `session/cancel` only once no tool, daemon or held prompt would be cut
   (`docs/core-rewrite-entry.md`, "A message during a turn"). ACP marks no end of a message either:
   agy ends each model step with its `usage_update`, and what the step
   wrote is delivered then, also while the turn waits on a command or a
   subagent. (Qwen Code and MiniMax Code are dropped from the
   rewrite: #1721.) Antigravity (#1629) takes the identity at system rank
   (`_meta.antigravity.systemPrompt.append`), the model and the effort by
   `session/set_config_option` and images, and it also wakes by itself between
   prompts. A request that waits outside the adapter's main loop, as a setter
   to the running agent, takes only its own answer: all else, the process's
   exit included, stays once and in order in the one stream the main loop
   reads, and what an old process left is handled before a new one replaces it
   (`Kit::wait_msg`, the kit's one rule of order). ACP marks no end for such a turn: it is over after 3 s without
   anything (20 s after a tool or a thought), and a prompt committed meanwhile
   waits, as a live turn of its worker (point 9). Its text belongs to the one
   turn that ran tools since the process started; with none or several it is
   kept without an owner. ACP does not say what a text answers either. But since 1.5.15 agy
   ends a prompt only when its commands, timers and subagents in the background
   are over, so what a turn left behind is no more than its daemons
   (`IsDaemon` in a tool call), or its work if it did not end in order (an
   error after a tool), until the next prompt that does. While
   another asker (author and `place` of the input, contract 1.8) has any of
   that in the session, the text of a prompt is kept and the turn counts as
   unanswered; otherwise it is the answer. All of it ends with the process of
   agy (seen with 1.5.32, killed and closed): a workspace change keeps it, and
   a session loaded in a new process starts without any. An older agy is
   not opened.
   Nothing is granted before the session is set up. Only its exact quota
   sentence, before any activity or grant, is a refusal that may be sent
   again; with several accounts of the owner (#1691) a 429 is one too, and the
   next account takes the prompt, by the kit's path for Claude's seats: the kit
   gives a prompt again, or lets a goal go on, only once nothing that came during
   the change is left to handle, so a Stop wins; a continuation only while the
   goal is still the active one it was granted for. The kit alone holds it until
   then; on another account it goes to a new process, and bringing that process
   authorizes nothing: the prompt is due again and passes the same checks.
   Muse (#1631) is in the same adapter but not over ACP: `muse acp` has no steer, no system rank, no account and no reset, so it
   runs as `muse serve` (MSP v1), one process for the life of the session where
   the old engine starts one per turn. Its own turns have an id and an end, and a
   prompt committed meanwhile waits in Muse's queue; a Stop of that prompt is
   done when both are. But Muse tells the model the result of work in the
   background in whatever turn runs then. So the rule is Antigravity's: while
   another asker has such work, the text of a prompt is kept and the turn counts
   as unanswered. Muse itself says when nothing is left, a result not yet told
   included (`quiescent` of `session/read`). The adapter keeps no record of it
   on disk. Tried with Muse 1.4.29, killed and closed in order: a command in the
   background reports nothing after its process. Muse keeps the rest itself and
   shows it: the end of a monitor waits for the next turn (`quiescent` is false
   until then) or, after an ordered end, wakes the session at once, as an agent's
   does; a schedule goes on, and each time it fires is an item of the turn. None
   of these has a known asker. A quota is a refusal before work only where
   Muse's durable log shows the provider's 429 and no model step or tool of that
   turn.
6. **Native fixture harnesses** (`tests/native_fixtures`) stand in for the
   harnesses in CI: a fake Claude Code (stream-JSON),
   a fake Codex app-server, a fake ACP agent and a fake `muse serve`. Each acts
   out the directives in its own native protocol, so the suite checks the real
   adapter's translation. The `agent-sdk` route runs on a stand-in of the SDK and, in
   CI, also on the pinned official one, both over the same fake Claude Code. The worker-crash directives (`crash_before_commit_once`,
   `crash_after_accept_once`) are about the adapter process itself; the kit
   honours them only with `--test-faults`.
7. **Nothing ambient** (F16): the harness gets exactly the environment given
   with `--env`; helpers the harness launches (MCP server, hooks) find the
   adapter only through the socket path and placeholders in their own
   arguments.
8. **One list of extra MCP servers** (#1630): the owner's, read by the kit with
   its custody checks; an adapter only writes it in its harness's format. A
   profile whose harness may also start servers of its own refuses the list
   (Antigravity and Muse: refuse to start where they would find any, but
   Antigravity accepts its own servers that the list names, and does not give
   those again in the session; Muse is
   also asked what it runs; Claude has a switch that leaves
   its own out)
   ([core-rewrite-entry](../core-rewrite-entry.md)).
9. **The worker that holds a session's lock owns its live turn, also when the
   core restarts** (#1633, `adapters/kit/src/driver/owner.rs`). It is the one
   process that holds the harness's input, sees the turn end and can write its
   outcome, in every adapter; another owner would need to take over pipes it
   does not have. So the host leaves a worker with a running turn alone, the
   worker keeps the turn until its outcome is in the journal, and then it
   leaves. The next worker waits for the lock; meanwhile it tells the core
   that the turn shows work, so the silence deadline stands for it, and it
   passes a Stop or a deadline on through the socket named beside the lock, for
   that session and turn only. A harness that does not stop in 4 s is ended by
   its owner. An owner that does not answer is ended by the next worker with
   everything below it: that exact process (number, start time and boot), seen
   to end. So is a harness that outlived its worker. The core says "Stopped"
   only when the next worker opened the session, or reports the outcome.
   With no core for 30 min and nothing from the harness, the turn is stopped.
   An outcome that the journal cannot take keeps its worker too, with the lock:
   it tries again, at most 5 s apart, and leaves once it is written. A Stop, or
   a core that waits for no turn, bounds that to 4 s more, and the log says what
   is lost. While its core is away, the session's controller calls are refused at once,
   the stop hooks and tool calls the harness holds are let go, and no tool is
   refused, and nothing steered, for first words that nobody can read (#1687).
   The supervisor of `agent-sdk` is part of the harness here: it lives as long
   as its worker keeps the turn, and what ends an owner, or the harness it left,
   ends the supervisor and all below it. The bridge proves a Stop, or ends
   Claude, within 3 s, before the worker's own 4 s.

   What may have been given is no proof of a native session: the journal's
   `given` only stops a replay. The seed, and the standing identity where only a
   prompt can bring it, are owed until the harness answered a turn: they are in
   each prompt until then, because twice is harmless and never is not. A journal
   that is damaged is an error, not a new one, and stays as it is. Claude resumes its session where the harness
   answered a turn of it or Claude Code has a record of it, and begins it
   otherwise; one that took a turn and has no record is refused, not replaced.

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
