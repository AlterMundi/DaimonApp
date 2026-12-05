# Human original delivery

**Fundamental invariant.** A paired human original, text or voice, from
Telegram or the web, is enough. Gateway learns that the human sent it,
retains it, restores the receiving session if necessary, verifies that the
native session took it and makes sure the reply is projected. The human never
resends the message, asks for status or restarts anything. It does not matter
how dead the receiving session is.

Nicolás stated the rule this way (2026-12-05, originals 674090062 and 674090061,
relayed by DaimonGateway instruction 692919ef):

> "No importa si la sesión a la que estoy hablando está muertísima. GW tiene que
> enterarse de que mandé un mensaje y ocuparse de que la sesión lo reciba y
> conteste. Si no el software es impredecible e inusable."
>
> "Tiene que ser más que suficiente acción para que todo el sistema atento a mi
> voz repare lo que tenga que reparar para continuar."

Treat a new feature that can leave a human original stuck, waiting for the
human to act, as a defect against this rule.

## Three stages, three receipts

| Stage | Receipt | Meaning |
|---|---|---|
| Reception | `interaction_sources` + `interaction_instructions` row | The original is retained. It survives restart and every later failure. |
| Incorporation | instruction phase `accepted` / `native_input_accepted`, `native_turn` | The native session actually took it. |
| Publication | `interaction_deliveries` / `topic_publications` parts | The reply was projected to Telegram or the web. |

The local owner reads all three for one original with
`--control CONFIG input delivery INSTRUCTION`. The result also shows Gateway's
own recovery receipt: attempts, first and last attempt, last outcome and next
attempt.

## What Gateway does

**Reception to incorporation.** When the receiving session cannot take an
original before native submission, the original becomes `retained_unsent`.
Examples: an unavailable or fenced native session, a console unit that did not
start, all Claude accounts limited, or a failed adapter start.
The delivery loop in `src/app/original_delivery.rs` starts with Gateway and,
by default, runs every 15 seconds. It selects known-unsent originals of the
paired human, oldest capture first in each conversation, and requeues each one
through the ordinary owner recovery path (`recover_retained_telegram` for
Telegram, the conversation requeue for the web). The admission epoch, Stop
fences, maintenance holds and the pinned native session are checked exactly as
for the operator command. Each attempt writes a receipt and schedules the next
one after 15 s, doubling to 10 minutes. It keeps retrying.
Notices are sent once per original, not on every attempt.

**Restoring a retired Claude writer.** An older original whose outcome is
uncertain fences the native session. A later original is not submitted while
another writer may still be writing to that session. Before requeueing, Gateway
looks for a proof that the old writer is gone:

- the existing exact proofs (aborted collector, accepted goal deadline);
- a **terminated writer**: the worker journal has a terminal receipt; every
  frame belongs to that original, its attempt and the pinned session and scope;
  the journal's native acceptance matches Gateway's receipt; and systemd reports
  the attempt's `daimon-worker-*.service` (`KillMode=control-group`) as
  inactive.

With a proof, Gateway records the existing boundary marker and releases only the
resume fence. The older original stays uncertain and is **never replayed**. The
new original then resumes the same native session, so the transcript, context
and goal are kept. The operator command for the same proof is
`input reconcile-claude-terminated-writer INSTRUCTION`.

**Busy is not dead.** A live writer is never interrupted and nothing issues a
Stop. While a turn is running, a requeued original takes the existing steer or
queue path and arrives at the next turn boundary.

**Goals.** Delivery never changes goal state. An original sent while a goal is
paused is delivered as ordinary input and the goal stays paused.

**Publication.** A reply part that Telegram definitely refused with 429
`retry_after` was not sent. Gateway returns the reply to `reserved` and
projects it again after the advertised wait. A lost response after a possible
send stays `uncertain` and is never blindly repeated.

## Limits

- **No history backfill by default.** Automatic delivery covers originals
  captured after the first activation, which is recorded in `bot_state`. To
  include earlier stranded originals, set
  `[interaction.original_delivery] backfill_since = "RFC3339"`. They are
  delivered in capture order.
- **A missing native transcript** (`claude_resume_session_missing`) cannot be
  restored with its context. That original keeps the existing `/new` notice
  and is not moved silently into a fresh session.
- **Uncertain originals** are never replayed. Only a later, distinct
  known-unsent original is delivered.
- **Disable** only for diagnosis, with
  `[interaction.original_delivery] enabled = false`.

## Qualification

- `tests/original_delivery_io.py` drives the real binary with a synthetic
  Telegram and Claude worker. It covers:
  - a dead receiver;
  - a console unit name still held;
  - all accounts exhausted;
  - a voice original;
  - a busy receiver (no interruption);
  - a definite 429 on the reply.

  In each case the reply arrives without a second human message, and the native
  submission happens exactly once.
- Rust tests:
  - `store::original_delivery`: candidate selection, capture order, cutoff,
    backoff and the three-stage status;
  - `terminated_writer_proof_requires_its_own_frames_and_acceptance`.
