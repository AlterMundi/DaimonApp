# Silence supervision and failure-storm circuit

Every paired human message must get a visible status within seconds, and one
failing topic must never keep retrying in a loop while the human sees nothing.
This is P0 "detect silence and cut storms" of the 2026-12-07 stability plan.
The supervisor lives in `src/app/silence.rs` and its durable records in
`src/store/silence.rs`.

## What the human sees

A supervision pass runs every two seconds, independently of models, quota and
topic writers. A human original (Telegram or web) that is not yet incorporated
by its native session after `status_after_seconds` (default 10) gets one
short status as a reply to the message: waiting behind other work, being
delivered, retained for an automatic retry, uncertain, or not accepted. When
the session takes the message within that time, nothing is shown, also while
the topic's circuit is open. A reply notice that another path already sent to
the same message counts as its status, so the human never gets two.

Each human message has at most one status line. The first notice for a
message is a reply to it and its Telegram message is retained
(`original_status_lines`); every later notice for the same message (a held
reason, the steer receipt "tu mensaje ya entró en el turno en curso", a
native-session notice) edits that line in place instead of adding a message.
Only when the line can no longer be edited is a new one sent.

The wording is short and plain Spanish (or English for an English profile).
A cause is named only when it is known (`cause_words`: a console waiting on
a confirmation dialog, the account's usage limit, a busy console, an
unavailable session, a failed sign-in); an unknown cause is not guessed and an
internal code is never shown. A turn that fails shows "No pude terminar este
turno…" with such a cause, never the raw error chain, which stays in the log. Originals captured before the supervisor
first started are history and get no late status. The per-route ten-second
waiting notice is replaced while supervision is enabled. The status is also
part of `input delivery ID` (`supervision`).

## Circuit

Each finished routed attempt is recorded once per topic, keyed by its native
turn: a completed turn resets the streak; a failure adds to it with a
normalized cause (identifiers and numbers removed). Three consecutive
same-cause failures within 60 seconds open the topic's circuit and persist it.
Later failures count on the same circuit; a restart keeps it open. The topic
notice ("Esta sesión falló varias veces seguidas…") and the one Alerts
incident of the storm come from the topic turn-failure guard
(`src/store/turn_failure_guard.rs`), which reads the same settled turns, so a
storm is never reported twice. That notice is the status of the originals
whose turns failed in the episode; they get no second line. A later original
says "los últimos intentos en esta sesión fallaron" only while the circuit's
last failure is under ten minutes old; an isolated or older failure is never
announced as a run of failures.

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
- after two minutes without a new failure (`CIRCUIT_PROBE_AFTER_SECONDS`) the
  circuit is half open: automatic rounds, including the redelivery of retained
  originals, may probe it again. A failed probe counts on the same incident and
  restarts the wait; a completed one closes the circuit. Retained originals no
  longer wait for the next human message once the cause has cleared.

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

## Repetition breaker

A session can also fail without failing: on 2026-12-08 a native goal blocked
on the human re-woke its Claude console every few seconds, and each wake-up
answered "still waiting for your message" in a few rotating phrasings. The
console forwarder projected every reply, the topic never became free for the
human's own messages, and the loop used up an account's quota. The repetition
breaker (`src/repetition.rs`, `src/app/repetition_guard.rs`,
`src/store/repetition_guard.rs`) stops such a loop in any topic, with any
harness or model.

**What it observes.** Every model-authored output of a topic: each completed
turn of every harness (goal rounds and continuations included, observed by a
pass every `supervision.interval_seconds`), and each Claude console reply
projected outside a Gateway turn (checked synchronously in
`topics console-output` before it is queued). Text is normalized (case,
whitespace, punctuation, markdown and markup, digits, dates and clock times)
and compared by character edit distance, so it works the same in every
language and script, with no word lists.

**When it trips.** A new output that near-duplicates any of the last
`lookback` outputs (similarity at or above `similarity`) extends the
topic's streak; otherwise a new streak starts. `consecutive` near-duplicates
in a row with no genuine human input between them trip it: the third by
default. Human input is a paired human original routed to the topic (Telegram
or Conversation, also when written in the general conversation) or a
Telegram message written there. A turn that answers a human input starts a
fresh streak, so a burst of queued human messages answered alike ("received
4 of 18", "received 5 of 18") never trips. Only outputs the session
produced by itself count: console replies outside a turn, goal rounds,
quota and rollout continuations, and native turns no admitted input started.
A turn answering distinct work from elsewhere (another topic's request or
result, a relay, a deploy probe) is neutral: it neither counts nor resets.
Internal rounds that never reach the topic (context checkpoints, workflow
bookkeeping) are not observed. Only outputs within `window_seconds` of each
other build a streak, so a scheduled check that answers alike every hour
never trips.

**On the trip.** One durable incident per topic (`repetition_incidents`):

- the running turn in that topic gets the same scoped interruption as
  `/interrupt`, which frees the topic;
- a Codex topic's active native goal is paused through its native goal
  control; a Gateway goal (other portable harnesses) is paused;
- a Claude console's forwarder, told by Gateway that its reply was withheld,
  sends the console's native interrupt key and types `/goal clear`, then
  reports the outcome (`topics console-stop`); it repeats this at most every
  30 seconds while duplicates keep arriving;
- automatic rounds into the topic (goal rounds, quota continuations, relayed
  results) are withheld and stay queued, not discarded;
- further near-duplicate outputs are withheld: console replies are refused
  before they are queued and model-authored topic publications are dropped
  before sending;
- an Alerts incident (`topic_repetition`, `worker_stalled`, text-free) is
  queued through the goal-recovery outbox when `[goal_recovery.alerts]` is
  configured, and revised with severity `error` when a stop control fails;
- the human reads one plain notice in the topic: the session was stopped
  because it kept repeating itself, and their next message resumes it.

A failed stop control never lets the loop through: duplicates stay withheld
and the alert says the session may still be looping. Other topics are not
touched. The paired human's next message in that topic resolves the
incident; outputs after it start a new streak.

## Owner controls

On the local owner socket: `input circuit list` shows open and resolved
incidents; `input circuit close TOPIC` closes one after its cause is fixed.
`input repetition list` shows repetition incidents with each stop control's
outcome; `input repetition close TOPIC` closes one without a human message.

## Configuration

`[interaction.supervision]`, all optional: `enabled` (true),
`interval_seconds` (2), `status_after_seconds` (10), `failure_threshold` (3),
`failure_window_seconds` (60) and `projection`, an owner-only path where each
pass writes a text-free `telecodex.gateway-supervision/v1` projection (open
circuits with counts, number of originals still silent).

`[interaction.repetition_guard]`, all optional: `enabled` (true),
`consecutive` (3, bounded 2 to 50), `similarity` (0.85, bounded 0.5 to 1.0),
`lookback` (4, bounded 1 to 16) and `window_seconds` (900, bounded 30 to
86400). No configuration change is needed to
get the defaults.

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
