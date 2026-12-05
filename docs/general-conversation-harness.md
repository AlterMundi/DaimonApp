# The general conversation on any harness

The general conversation (the interaction entry, `InteractionConfig::entry()`)
carries the integrator duties: mailbox intake, the mandatory echo, heartbeat
attention, routing and handoffs, returns from other conversations, the
integrating controller and goals. This document describes the harness-neutral
layer that lets those duties work whether Codex or Claude serves the general.

## Selection

```toml
[interaction]
general_harness = "claude"   # omitted or "codex" keeps Codex
[interaction.claude_foreground]
interaction_direct = true
worker_command = [".../gateway-worker.mjs", "--profile", "...", "--topic-models-v1", ...]
```

`general_harness = "claude"` requires an interaction-direct `claude_foreground`;
validation refuses anything else. The selection is configuration, read at
startup, so a switch is one restart and a rollback is the previous file.

## Duties as deliveries

Every internal return to the general (heartbeat attention with its mailbox
offers, workflow returns, routed returns, Live/foreground context) is already
reserved as one native return with an idempotency key (`return id`,
`attempt`) and a no-replay rule. `workflows::deliver` is the single sink and
now dispatches on the selected harness (`src/app/general.rs`):

| | Codex (default) | Claude |
|---|---|---|
| Idle general | native tool output of a new turn | attributed next-turn input |
| Busy general | steer of the running turn (not heartbeat) | queued behind the running turn (heartbeat waits for idle) |
| Readiness | `bounded_idle_readiness` | session busy or a running portable/delivery turn |
| Receipt | `workflow_native_outcome_attempt` | same, plus `general_deliveries` |

### Claude delivery

`general::deliver_claude` retains one row in `general_deliveries` keyed by
`{kind}:{return id}@{attempt}` (the same key cannot carry different content)
and queues it on the general's worker. `foreground::run_general_delivery` then:

1. starts a local turn on the general session and links the reservation to it
   (a heartbeat also claims its exact execution);
2. resumes the general's latest completed Claude session (human originals and
   deliveries share one native session; `general_continuation_on`);
3. sends the packet as attributed Gateway context (`humanOriginal: false`,
   `routedHuman` and `routedHostAccess`), with the general's topic and
   workspace so a Code Mode console keeps one session, and with the
   integrating controller bound to that exact delivery;
4. settles: `delivered` (reservation `accepted` with the native session id),
   `uncertain` once the worker committed it to a native session (never
   retried), or `retained_unsent` before that (the reservation's normal
   bounded retry applies).

A restart turns another writer's queued deliveries into `retained_unsent` and
its sending ones into `uncertain`, failing their local turns. Owner
diagnostics: `general deliveries` on the owner socket (receipts, no content).

Human originals to a Claude-served general take the existing Claude route
(`capture_portable_turn` → `run_portable_turn`) without an explicit target,
and name the general's topic and workspace as above.

## Staging

This layer lands in stages; until every stage passes
`scripts/integrator_claude_qualification.py`, keep `general_harness` unset.

1. Selection, the delivery sink, the delivery journal, readiness, human
   originals (this stage).
2. A fresh Claude general without a Codex thread (native anchor), the echo of
   Claude exchanges, controller operations for the Claude general, the
   rebind of the general to a new topic.
3. Steer of a running Claude turn, goals, voice and files, Observer card.
4. Qualification of every duty and the cut-over plan.
