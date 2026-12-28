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

A message written in the topic that receives it, and still on its way there
(queued, being submitted or steering into the running turn), gets no text
status: its reactions in that topic (👀 received, then ✍ being answered)
already show it, and a bot reply quoting it reads as the message being sent
again. It gets a status only if it is then retained, uncertain or not
accepted. A message relayed from another conversation (the general routing it
to a topic) keeps its status where the human wrote it. The independent
observer's projection still counts every message without a status.

One that needs no status any more (superseded, or answered since) is settled by
the owner, on the owner socket, with a reason:

    daimon-gateway --control CONFIG input silent list
    daimon-gateway --control CONFIG input silent settle INSTRUCTION REASON

It stops counting; nothing is sent, its delivery stays as it is and no status is
recorded as shown. `input delivery` gives the reason and the time under
`silence_settled`. One that is unknown, on its way, served or already told is
refused; a repeat keeps the first reason. Age never settles one. The list gives
the oldest 64 that can be settled.

One that the crossing of its topic to the new core found begun gets no line
here: the crossing tells the person of it. The Gateway does not know whether
that text arrived, so it stays counted, and the list names its `crossing`: the
id of the closing act, not of the move. In the Topic's state directory, the
`handover-MOVE.closed.json` with that act lists the instruction, and
`core/handover/MOVE.left-person.txt` is the text. The person was told when
`said.left` in `move.json` counts every part of it (`n`), none `unknown` or
still to be sent. The owner settles it then; otherwise once it was answered by hand.

Until 28 December 2026 enough inputs between sessions hid the person's messages
from the supervisor. What it had missed until a day before its first start with
that repaired gets no line weeks late: it stays counted until it is settled.

Each human message has at most one status line. The first notice for a
message is a reply to it and its Telegram message is retained
(`original_status_lines`); every later notice for the same message (a held
reason, the steer receipt "tu mensaje ya entró en el turno en curso", a
native-session notice) edits that line in place instead of adding a message.
Only when the line can no longer be edited is a new one sent.

The wording is short and plain Spanish (or English for an English profile).
A cause is named only when it is known (`cause_words`: a console waiting on
a confirmation dialog, the account's usage limit, a busy console, an
unavailable session, a failed sign-in, a console that could not start or that
closed while working); an unknown cause is not guessed and an internal code is never shown. A turn that fails shows "No pude terminar este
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
storm is never reported twice. That notice stands for no message of the person:
each one that a turn did not take gets one line of its own, also when the
episode was told before it. For an original of a topic that is this supervisor's
line (known unsent, Gateway delivers it again by itself). In a Claude-served
general nothing sends it again, so the guard writes a notice for each message
(`src/store/unsent_messages.rs`), quoted, that says so and asks for it again; one
refused for the usage limit says only what holds whether or not Gateway takes it
up again, and asks to look for an answer before writing it again. It is written
once per message, never again after a restart, waits unsent while the message is
on its way again, and is retired if a turn takes the message first. A message
written in Telegram is told there, and that origin is kept while the notice is owed; one written in the app is quoted in
Telegram only where the general is shown there (`telegram_entry_projection`).
In the app the message's own card says the same, with or without Telegram. The
notice is not written for a
message that a Stop of the person ended or one that may have reached the session.
Automatic inputs have only the episode's notice. An original in an open circuit
says "los últimos intentos en esta sesión fallaron" only while the circuit's
last failure is under ten minutes old; an isolated or older failure is never
announced as a run of failures.

The notice is the Gateway's own, sent through the topic publication journal in
the failing conversation's own thread, the general conversation included, with
no model and no turn. In the human's language it says what happened (with the
cause when known) and what the person can do: send the last message again if
there is no answer once the session is back, or `/new` for a fresh session in
that topic, which starts without the earlier conversation. In the general it
suggests another topic instead of `/new`. It says that messages are kept, never
whether one will be delivered again: that depends on receipts, schedules and
routes that the notice does not follow. There is one notice per episode, however long it lasts. An episode ends
when the latest finished turn of the session completed; a turn that completed
between two looks and was followed by failures ends nothing. One short all-clear
follows, only if the notice was sent; that the latest finished turn completed is
checked again in the transaction that sends it. A turn that a person stopped
(`/interrupt`, `/stop`, a typed stop order, the owner's `topics interrupt-turn`
or a coordinated Stop) neither opens, ends nor lengthens an episode, whether the
harness then reports it failed or completed. The order is recorded when it is
given (`person_stopped_turn`, `stopped_turn`), on the turn it was given for: a
voice Stop belongs to the turn that ran when the clip arrived, not to the one
that runs when it is transcribed, and a turn that had already ended keeps its
own result. Neither starts, retries or
replays anything.

| Reasons | Cause in the notice |
|---|---|
| `console_unit_start_failed`, `console_start_failed` | the Claude console could not start |
| `console_exited` | the Claude console closed while it was working |
| `console_permission_waiting`, `console_dialog_waiting`, `console_quota_menu` | the console was waiting for a confirmation |
| `console_writer_busy`, `console_workspace_busy` | the console was busy with other work |
| `topic_native_session_unavailable`, `claude_resume_session_missing` | the session was unavailable |
| `claude_api_auth_unverified`, `claude_subscription_auth_unverified`, `muse_subscription_credential_required`, `login_missing` | the account could not sign in |
| `console_native_continued_after_quota`, `console_native_active_after_quota` | the session went on working by itself after the usage limit |
| `quota_exhausted` and other usage-limit reasons | the account's usage limit was reached |
| any other | none is named |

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
- each failed probe doubles that wait (`circuit_probe_after`: 2, 4, 8, 16, 32
  minutes, then at most an hour, `CIRCUIT_PROBE_MAX_SECONDS`). A cause that does
  not clear by itself therefore costs about one automatic round per hour, never
  a round every few minutes for days (the Antigravity topic, 2026-12-10..13:
  about 640 redeliveries into a session that could not open). The circuit is
  never abandoned, and a human message still goes through at once.

A Claude Code native `/goal` that continues inside the console is not stopped by
this circuit; only Gateway-issued rounds are.

An owner can use `input circuit check TOPIC` to inspect an exact resident
Claude console without sending a message or starting a model. It closes the
circuit only after confirming that the previous native binding is unchanged,
the composer is visibly empty, no foreground or background work is present,
and the Gateway has no unconfirmed writes. A stale or failed check returns
the blocker and leaves the incident open.
An exact pre-submit rejection on that same binding does not hide the previous
completed turn. Ineligible scopes, unreleased writers and uncertain effects
still prevent reopening.

`[interaction.supervision] console_health_reopen = true` enables the same
check automatically for the configured owner's topics (default off). It
observes at most one open circuit per minute, with at least five minutes
between checks of the same incident, and records changes in the diagnostic
journal. A blocker is also shown in the topic once per cause and incident,
including across restarts. This is separate from the existing half-open input
probes. Neither inspection nor reopening retries an uncertain original.

The same supervisor can run an owner-selected resident Claude budget. Set
`console_budget = { max_live = 8, min_available_mib = 2048 }` under
`[interaction.supervision]` to opt in; these numbers are an example, not a
default. The supervisor checks managed live console units and host
`MemAvailable` once per minute. It attempts to park the least-recently-used
eligible console if it exceeds the count or memory floor, never the general
conversation. It refuses unsettled writes, queued work and active goals,
and leaves unrelated or directly attached consoles alone. The console
worker checks again under its writer lease and confirms its unit exited.
Parking leaves the selected native thread, workspace, account, and ledger
unchanged; the existing foreground path resumes the same native thread
when the next original arrives. It is not an admission limit or a Stop.

When a newly settled failure has no typed cause, retain the missing
evidence instead of a generic unclassified reason: the preparation receipt,
the native failure receipt, or the resident worker's terminal outcome.
These are diagnostic gaps, not causes. An observed worker reason still
takes precedence. Historical reasons are not rewritten, and a nearby
memory incident does not identify which process failed.

## Telling the daimon

The topic notice above is for the human. The daimon itself is told in its own
general (integrating) conversation (`src/app/topic_failure_alerts.rs`), so a
topic that cannot work no longer waits for the human to notice. An episode
opens when the newest settled turns of a topic all failed, recently and within
the same hour: two of them when the console could not take the turn (it
failed or exited at start, or a permission, login, usage-limit or other dialog
held it), three for any other cause. The daimon gets one attributed Gateway
delivery for the episode, `topic_failure_alert`, with the topic's title and
session, the number of failed turns, their times, the failure reason, the
console's start-failure class and the last console screen or blocking dialog
of that episode. The screen is reduced to its last lines without escape
sequences, identifiers, addresses, private paths or anything that looks like
a secret. Later failures of the same episode tell nothing new. When a turn in
that topic completes, one short resolution follows; an episode that ended
before the daimon was told stays quiet.

The delivery uses the general delivery journal of a Claude-served general (the
journal its heartbeat returns use), queued behind the general's running turn,
with the general's host access so the daimon can repair its own console. It
does not wait for the heartbeat producer. A known-unsent delivery is queued
again at most three times; one that may have reached the native session is
never resent. It is not sent to the human, starts no work in the failing topic
and replays none of its originals. The general conversation is never told
about its own console, and a Codex-served general is not told yet; the Alerts
incident of the turn-failure guard and its daimon report remain the record
there.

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

When the native receipt arrives (`steer_accepted`) for a message written in
the topic that took it, its reactions already show it (✍ being answered) and
no text receipt is posted there. A message the general conversation relayed to
a topic whose turn was executing other work (a goal round, a late packet, a
delegation) gets one receipt, "tu mensaje ya entró en el turno en curso (…)",
where the human wrote it and in the topic itself, in its Telegram topic and web
view. The receipt names what the turn runs: a session's request to its own
topic (its own `/goal` set through the controller) is a round of its goal,
never "una consulta que le delegó otra sesión". A receipt replayed after a
Gateway restart shows nothing twice.

Only the paired human's messages and non-goal cross-topic `session_request`
handoffs carry marked reply instructions (`[Gateway reply ID]` …
`[Gateway end reply ID]`), each naming its actual sender; a `session_request`
live reply returns internally to the calling session, never as the human's
answer. Attributed session context steered into a turn (`session_result`,
`claude_goal`, etc.) carries no reply markers and never emits `steer_reply`. A
marked block addressed to any session-authored input is never promoted to the
turn's human answer or forwarded to Telegram. When text follows one or more
closed marked blocks, each eligible block is published once to its own message
and the trailing text becomes the turn's text (or interim reply).

A request a session makes to its own topic (only a Claude goal control may)
runs in the same native conversation and its answer is published there. Its
result is never returned to the topic as a new input ("Selected local session
dependency returned…"); a final result only closes the request.

An encargo a topic receives is a visible item of that topic's conversation
("Encargo de #Caller: …" in Telegram and in the web topic view), and the
requesting topic shows the request it sent.
A console turn that did not negotiate steering when it started cannot take a
steer: its new originals stay queued with the busy status above, and nothing is
pasted outside the turn protocol.

While an original waits, the supervisor also writes a per-console marker that
the Claude console hooks read to refuse blocking tools and end native goal
continuations. See [Human waiting](human-waiting.md).

## Owner controls

On the local owner socket: `input circuit list` shows open and resolved
incidents; `input circuit close TOPIC` closes one after its cause is fixed.

## Configuration

`[interaction.supervision]`, all optional: `enabled` (true),
`interval_seconds` (2), `status_after_seconds` (10), `failure_threshold` (3),
`failure_window_seconds` (60) and `projection`, an owner-only path where each
pass writes a text-free `telecodex.gateway-supervision/v1` projection (open
circuits with counts and `next_probe_at`, number of originals still silent).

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
