# Silence supervision and failure-storm circuit

Every paired human message must get a visible status within seconds, and one
failing topic must never keep retrying in a loop while the human sees nothing.
This is P0 "detect silence and cut storms" of the 2026-12-07 stability plan.
The supervisor lives in `src/app/silence.rs` and its durable records in
`src/store/silence.rs`.

## What the human sees

A supervision pass runs every two seconds, independently of models, quota and
topic writers. A human original (Telegram or web) that is not yet incorporated
by its native session after `status_after_seconds` (default 5) gets one
specific status as a reply to the message: waiting behind other work, being
delivered, retained for an automatic retry, uncertain, or not accepted. A reply
notice that another path already sent to the same message counts as its
status, so the human never gets two. Originals captured before the supervisor
first started are history and get no late status. The per-route ten-second
waiting notice is replaced while supervision is enabled. The status is also
part of `input delivery ID` (`supervision`).

## Circuit

Each finished routed attempt is recorded once per topic, keyed by its native
turn: a completed turn resets the streak; a failure adds to it with a
normalized cause (identifiers and numbers removed). Three consecutive
same-cause failures within 60 seconds open the topic's circuit and persist one
incident. Later failures count on the same incident; a restart keeps it open.
The topic then gets one plain message saying that automatic retries are
stopped, and every pending original in it gets a status immediately.

While a circuit is open:

- automatic rounds into that topic are withheld: the original-delivery
  reconciler, late packets, Gateway goal continuations and session requests
  stay retained and queued, and native Codex goal retries wait at their goal
  boundary. Nothing is cancelled, replayed or reordered. A quota continuation
  still runs once the provider verified renewed allowance: like a human
  message, it is a single safe probe.
- human ingress and status stay available. A new human message is dispatched
  as the one safe probe; when a turn in that topic completes, the circuit
  closes, the topic is told, and the retained work resumes through the
  ordinary recovery paths.

A Claude Code native `/goal` that continues inside the console is not stopped by
this circuit; only Gateway-issued rounds are.

## Owner controls

On the local owner socket: `input circuit list` shows open and resolved
incidents; `input circuit close TOPIC` closes one after its cause is fixed.

## Configuration

`[interaction.supervision]`, all optional: `enabled` (true),
`interval_seconds` (2), `status_after_seconds` (5), `failure_threshold` (3),
`failure_window_seconds` (60) and `projection`, an owner-only path where each
pass writes a text-free `telecodex.gateway-supervision/v1` projection (open
circuits with counts, number of originals still silent).

## Independent observer

Daimon Alerts reads that projection from outside the Gateway with its
`gateway_supervision` target (`scripts/gateway_supervision_probe.py` in
daimon-alerts). One target is one incident: `turn_circuit_open`,
`original_silent`, or `gateway_supervision_stale` when the Gateway stops
writing for 30 seconds (down or hung). Bodies and operator permits keep their
own targets in the same observer, which runs every 30 seconds.

## Acceptance

`store::silence::tests::storm_of_176_failures_opens_one_durable_circuit_and_both_originals_get_status`
simulates 176 failures two seconds apart with two human originals and a
restart in the middle: the circuit opens at the third failure, stays open
after the restart, both originals have a durable status, there is one
incident, automatic redelivery is withheld, and one completed turn closes it.
daimon-alerts `tests/gateway_supervision_io.py` covers the observer side: one
incident across an observer restart, a stale Gateway, and an unreachable body
reported on its first observation.
