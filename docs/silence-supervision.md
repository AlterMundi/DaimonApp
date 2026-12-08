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
same-cause failures within 60 seconds open the topic's circuit and persist it.
Later failures count on the same circuit; a restart keeps it open. Every
pending original in that topic gets a status immediately. The topic notice and
the one Alerts incident of the storm come from the topic turn-failure guard
(`src/store/turn_failure_guard.rs`), which reads the same settled turns, so a
storm is never reported twice.

While a circuit is open:

- automatic rounds into that topic are withheld: the original-delivery
  reconciler, late packets, Gateway goal continuations and session requests
  stay retained and queued, and native Codex goal retries wait at their goal
  boundary. Nothing is cancelled, replayed or reordered. A quota continuation
  still runs once the provider verified renewed allowance: like a human
  message, it is a single safe probe.
- human ingress and status stay available. A new human message is dispatched
  as the one safe probe; when a turn in that topic completes, the circuit
  closes and the retained work resumes through the ordinary recovery paths.

A Claude Code native `/goal` that continues inside the console is not stopped by
this circuit; only Gateway-issued rounds are.

## Messages during a running turn

A turn can run for hours: an encargo another topic sent, a return, a goal
round, or a native `/goal` that keeps continuing in the console. A human
original must not wait behind it, whoever started the turn. Gateway therefore
negotiates steering for every turn of a harness with a safe native injection
point (Claude console and SDK, Muse, Qwen and MiniMax; Codex through
`turn/steer`), and admits the paired human's original into any running turn
of their own topic whose work is authorized for that human. A later original
from the same human enters that turn as a steer. Antigravity has no safe
injection point: its originals stay queued with the busy status above.

The Claude console asks for an answer at once: the steered text carries a
short delivery instruction to answer the human in their language, in one or two
sentences, say what it is doing and ask whether to continue, then go on unless
the human asked otherwise. That first answer is published as a real reply as
soon as the next tool result arrives (or with the final answer), not held as a
draft until the turn ends. The console pastes it while the native turn runs, and Claude Code takes
it at the next tool boundary. A late-originals packet of the same human joins
the same way instead of starting its own turn.

When the native receipt arrives (`steer_accepted`) and the turn was executing
other work (a goal round, a late packet, a delegation), the human sees one
receipt: "tu mensaje ya entró en el turno en curso… sin esperar a que
termine". It is shown where the human wrote and, when that was elsewhere (the
general conversation routed the original here), in the topic itself too, in its
Telegram topic and web view. A receipt replayed after a Gateway restart shows
nothing twice.

An encargo a topic receives is a visible item of that topic's conversation
("Encargo de #Caller: …" in Telegram and in the web topic view), and the
requesting topic shows the request it sent.
A console turn that did not negotiate steering when it started cannot take a
steer: its new originals stay queued with the busy status above, and nothing is
pasted outside the turn protocol.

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
daimon-alerts). One target is one incident: `original_silent` when the
supervisor could not make a status visible, or `gateway_supervision_stale` when
the Gateway stops writing for 30 seconds (down or hung), which is exactly when
the in-process guard cannot report. Bodies and operator permits keep their
own targets in the same observer, which runs every 30 seconds.

## Acceptance

`store::silence::tests::storm_of_176_failures_opens_one_durable_circuit_and_both_originals_get_status`
simulates 176 failures two seconds apart with two human originals and a
restart in the middle: the circuit opens at the third failure, stays open
after the restart, both originals have a durable status, the turn-failure
guard keeps one Alerts incident for the whole storm, automatic redelivery is
withheld, and one completed turn closes the circuit and resolves the incident.
daimon-alerts `tests/gateway_supervision_io.py` covers the observer side: one
incident across an observer restart while the Gateway is stale, and an
unreachable body reported on its first observation.
