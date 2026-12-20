# ADR 0010: A goal waits as a state; deterministic events wake it

Status: proposed (Rewrite v1, 2026-12-20)

## Context

A goal continues only when the harness's stop hook asks
(`continuation_request`). When the model ended a turn while only background
work was pending (Claude Code background agents, a systemd unit, CI), the
core granted every request: the model answered "nothing new" several times a
minute until the loop brake (#1636) paused the conversation. That spends
tokens, writes to the human, and uses the brake as the mechanism instead of
the last resort. The harness already knew that a wake was coming: Claude Code
tells the model "you will be notified when it completes".

Determinism before inference: waiting is a state, and something that is not a
model wakes the model only when the awaited condition holds.

## Decision

1. **The goal waits.** `Goal.waiting: Option<GoalWait>` (stored, so a waiting
   goal resumes as waiting after a restart) holds the reason, the wake
   condition (`WakeOn`: `message`, `background`, `time`, `unit`, `file`,
   `command`), an optional deadline, the poll interval and who parked it
   (`harness`, `model`, `core`). It is a sub-state of an active goal: its
   status stays `active`, so its revision, the native goal mirror and the
   authority it gives a chain are unchanged. A pause, a completion or a new
   goal ends the wait; so does the human's resume.
2. **No continuation while it waits.** The pre-continuation check refuses with
   `waiting`; the core's own resume after a restart is not started either.
3. **What wakes it.** Any new original of the conversation (a human message,
   a session request, a consultation's result, a message of the core): its
   own turn follows. The end of the harness's background work: the harness's
   notification reopens the native turn, and the core continues the goal
   itself only if nothing did within `wait_background_grace_ms`. A time or a
   deadline: the core's clock. A unit, file or command condition: the host
   checks it off the core's thread (`Effect::Watch`, `look`), one check at a
   time per conversation, and reports it with `Core::watched`; never a
   model. A condition that holds counts as a new external result for the
   loop brake. A wake of the core's own is a continuation turn (counted by
   the brake) whose prompt says what woke it, on every harness, also one
   without a native goal.
4. **The harness reports background work.** `AdapterEvent::Background
   { tasks }`, sent whenever it changes. A continuation request that passes
   every other check while tasks are pending parks the goal on
   `background`; an empty list wakes it. Per harness:
   - Claude: the stream-JSON frames `background_tasks_changed` (the list)
     and `task_notification` (one task over) are the evidence; a new
     process (`system/init`) has none left.
   - Codex: none. `codex app-server` has no background task that wakes a
     thread by itself, so there is nothing to report; the model uses
     `goal_wait`, and the back-off below covers the rest.
   - ACP (Antigravity, Goose, Muse): none. These profiles declare no native
     goal, so no stop hook asks to continue and nothing would be refused;
     `goal_wait` still wakes them, through the core's own turn.
   Background work ends with the worker that ran it: a wait for it that a
   new worker never reported becomes a timed re-check.
5. **`goal_wait`.** A controller op and MCP tool next to `goal_get`,
   `goal_set` and `goal_clear`: a reason and at most one condition
   (`seconds`, `unit`, `file`, `command`), a `deadline_seconds` and an
   `every_seconds`. It needs an active goal (`no_goal` otherwise, `paused`
   for a paused one); arguments out of bounds are refused. This is the
   goal-bound form of #1790's `wake_me`: the conditions, the host checker
   and the wake are the same pieces, and a wake for a conversation without a
   goal can reuse them by delivering an internal original instead.
6. **The safety net.** A continuation that completes having run no tool parks
   the goal on a time: `wait_backoff_ms`, doubling with each such
   continuation in a row, up to `wait_backoff_max_ms`. At the brake's idle
   bound the brake decides, as before. `wait_backoff_ms: 0` turns it off.
7. **Observable.** The observation view shows each conversation's
   `goal_waiting` line (`goal waiting: <reason>, wakes on <condition> ... or
   any message`), and `GoalView.waiting` carries it to the harness and to
   `goal_get`.

## Consequences

- A command condition runs a program the model chose, on the host, without a
  shell, with a cleared environment (`PATH`, `HOME`, `LANG`, the user's
  service manager), in the workspace, for at most 30 seconds, killed with its
  process group after that.
- A goal whose continuations write text without tools is paced by the
  back-off; the brake already counted such turns as idle.
