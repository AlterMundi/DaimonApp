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

**A worker that ends before the write.** A Claude worker checks its
configuration again after Gateway committed the original. When it ends there
(`gateway_submission_not_recorded`), or its console draft never reached Enter
(`console_draft_not_submitted`), it proves that it wrote nothing: the original
becomes `retained_unsent` like one refused before the commit, and the same loop
redelivers it in the same session. With any sign of exposure (a native
acceptance or receipt, a correction taken along, a quota refusal) it is not,
and the notice says that it may have arrived and is not resent. The human is
asked to send it again only when no resident attempt could have written it and
nothing speaks of exposure.
After six such refusals in a row, with no completed turn of the session in
between, the loop and the late packets stop trying and the human is told once,
in the web conversation of origin when there is no Telegram message; the
next turn that completes there starts them again. An original delivered after a
later message of the human already ran says when it was written.

A quota refusal before any work is another case: Claude already holds the
message in the session's history. Gateway does not send its text again; it
tries to continue it once after the reset, and the notice says so.

**Restoring a retired Claude writer.** An older original whose outcome is
uncertain fences the native session. A later original is not submitted while
another writer may still be writing to that session. Before requeueing, Gateway
looks for a proof that the old writer is gone:

- the existing exact proofs (aborted collector, accepted goal deadline);
- a **terminated writer**: the worker journal has a terminal receipt; every
  frame belongs to that original, its attempt and the pinned session and scope
  (the one the turn resumed, or the one it created once Claude took the
  original); the console itself can live on;
  the journal's native acceptance matches Gateway's receipt; and systemd reports
  the attempt's `daimon-worker-*.service` (`KillMode=control-group`) as
  inactive.

A Claude console cannot always confirm a paste. One that failed before Enter was
not submitted: an original is retained, and a correction is delivered after the
turn. After Enter only the native transcript tells. The turn goes on and watches
it: an original or a correction that appears is accepted and answered as any
other. Steering stays open. A correction that does not appear within 15 s of
the later of Claude's last answer and the last write is uncertain by itself.
The turn completes with its answers, the session stays free, and the human is
told once, with the text, because nothing sends it again. A Stop received
meanwhile decides instead, and such a correction stays uncertain. If Claude
answers it after the turn closed, the console forwarder never posts a marked
reply block as topic text: it offers the block as that correction's reply
(`steer=`), which Gateway publishes once by the correction's route or leaves
unresolved when it cannot establish the owner, and posts only the text after
it. One rule classifies the whole message, updates included, before anything
goes out, also as a turn's first words. It is all or nothing
per message: one forward scan, in which every reply and update block opens and
closes alone on its line at column 0, no marker stands inside a block or
anywhere else, and every reply can be delivered (a UUID, not empty, within
Gateway's 64 KiB bound). Then each reply goes to its correction and the updates
and the rest to the topic, in either order. Otherwise the whole message is held
unresolved (`unresolved-replies.jsonl`) and the forwarder moves on to the next
message. A worker that dies in a turn with corrections
leaves them unresolved; the terminated-writer proof below still frees the
session.

With a proof, Gateway records the existing boundary marker and releases only the
resume fence. The older original stays uncertain and is **never replayed**. The
new original then resumes the same native session, so the transcript, context
and goal are kept. The operator command for the same proof is
`input reconcile-claude-terminated-writer INSTRUCTION`.

An admitted local session request can use this same proof before its own
dispatch. It remains an attributed handoff, not a paired human original, and
does not make previously retained handoffs eligible for replay. Session results
do not trigger this recovery.

**Busy is not dead.** A live writer is never interrupted and nothing issues a
Stop. While a turn is running, a requeued original takes the existing steer or
queue path and arrives at the next turn boundary. A paired human's attachment
original steers a running Claude turn as text does, with its retained files as
file references (docs/conversation-files.md).

**Goals.** Delivery never changes goal state. An original sent while a goal is
paused is delivered as ordinary input and the goal stays paused.

**Publication proof is per original.** `input delivery` reports
`published` only when an answer that belongs to this original has every part
acknowledged at its destination: a reply delivery through one of the
original's own requests (and, when the result names what it covered, naming
this original), or a topic answer of the original's own native turn. The
echoed input, notices, quota and control messages, another original's reply
and a different native turn are listed as receipts but never prove delivery.
A partly acknowledged answer is `partial`; one with a lost acknowledgement is
`uncertain`. The status also carries `next_action`.

**Gateway's own failures.** A turn that fails inside Gateway no longer
collapses into a null outcome and a generic bubble. Gateway retains
`$.gateway_failure` with the failed stage (`preparation`,
`native_submission`, `native_turn` or `dispatch`), a coarse cause when it
knows one, and its certainty about native exposure read from the receipts in
the same transaction (`not_submitted`, `possibly_submitted`, `accepted`, and
`refused_before_work` or `cancelled` when it ended without exposure). One
decision serves every writer of that record, and a later failure of the same
turn never lowers what it already says.
The human gets one plain notice per original and kind that says what
happened and what Gateway does next; the raw error stays local. The kind comes
from the `next_action` of `input delivery`, so the notice promises only what
will happen. A quota refusal whose continuation is armed says that the task
goes on by itself, from the same fact the claim reads. When that continuation is
withdrawn, or ends without being accepted, the human is told once in the same
place, unless a later message of theirs took its place.

| Last reliable evidence | Automatic action |
|---|---|
| Known unsent (`not_submitted`) | The delivery loop redelivers the same original. |
| Accepted, turn lost | The loop reattaches the Claude collector: it reads the exact native terminal receipt and publishes the reply, on its own 15 s to 10 min schedule (`collector_recovery`). It never resubmits. |
| Possibly submitted | Kept uncertain and visible; never replayed. |
| Quota refusal, continuation armed (`continues_after_quota_reset`) | One attributed turn continues the task once there is quota again. |
| Reply part with a lost acknowledgement | Kept uncertain; never repeated. |

**Console replies outside a Gateway turn.** The console forwarder advances
its cursor past a reply only after Gateway accepted every part. A refused or
unreachable post keeps the reply pending (also across a forwarder restart or a
Gateway turn that starts meanwhile) and retries with a bounded backoff;
Gateway deduplicates by source, so a retry after a lost acknowledgement
publishes once. A reply longer than one console output goes whole, as ordered
parts with stable derived sources, instead of being cut at 4000 characters.

**Complete replies inside a long Gateway turn.** A turn publishes only its
last reply. Every other complete reply (end_turn, main thread) that the session
writes while the turn is open, for example during native `/goal`
continuations or after a background notification, is its own message: once
later text supersedes it, the worker lists it in the console's
`interim-replies` and the forwarder posts it through the same
`topics console-output` path, with the native message uuid as source, while
the turn keeps running. The forwarder's cursor waits at a reply the worker has
not settled; after the turn closes, an unlisted reply among the rows that turn
took (`turn-rows`) was its answer and is skipped. A correction reply the worker already
published as `steer_reply` is listed as settled and not posted again, and a
listed reply is never also recovered as a turn's answer from its terminal
receipt. Each complete reply therefore reaches the topic once, as the
session's own output.

**Answers to messages steered into a running turn.** A paired human's message
pasted into the running turn owes a visible answer before the console runs
another main-thread tool (`docs/human-waiting.md`, "A steered human message
owes a visible answer"). With live replies the closed
`[Gateway reply <id>] … [Gateway end reply <id>]` block is published as that
message's `steer_reply` as soon as the message that calls the next tool
records it, once; the turn's final answer does not repeat it. Progress the
session means for the human while it keeps working goes in
`[Gateway update] … [Gateway end update]` blocks, which the forwarder posts
once each as their own messages. The first words of a turn a paired human opened
are posted the same way without markers (`docs/human-waiting.md`, "A turn a
human opens starts with words"); other text beside tool calls is not published.

**Publication.** A reply part that Telegram definitely refused with 429
`retry_after` was not sent. Gateway returns the reply to `reserved` and
projects it again after the advertised wait. A lost response after a possible
send stays `uncertain` and is never blindly repeated.

## Late originals packet

Nicolás decided (original b267b385, addition 44c28f4c) that an original which
reaches its session too late is history, not a live instruction. Originals
retained longer than `late_after_seconds` (default 30 minutes), and the
backlog captured before automatic delivery began, are delivered to their
session **once**, together, as one attributed packet. They are never submitted
one by one afterwards.

The packet header is written in the human's language
(`[telegram] human_request_language`) and names the human
(`[interaction.original_delivery] human_name`). It says that the messages did
not arrive on time and may be completely out of date; that only what can still
have a real effect on the present matters; that anything in conflict with what
was changed or decided later, including later instructions in the same
conversation, does not apply; and that stop or pause orders in it are history.
It asks the session to (1) review which messages look like things genuinely
lost on the way (requests, decisions, ideas still relevant), (2) incorporate
them into its roadmap or project plan (the topic's roadmap or the relevant
compaii-goals document) and (3) if anything is unclear, open the question with
the human in the same conversation or send it to the Integradora (the general
conversation); the session chooses. The messages follow in capture order with
their original UTC capture time.

- **Admission.** The packet is a Gateway-authored input on channel
  `local-late-originals` with author kind `late_originals`, admitted through
  the ordinary local-session path to a portable topic. Stop fences and
  maintenance holds skip the topic; a busy session takes it at the next
  boundary through the existing queue or steer rules. Its answer is a reply in
  the same topic to the latest carried Telegram message. A packet that carries
  only web originals is answered in the web conversation the latest of them
  came from, like any web original: the web presentation shows it and the
  Telegram entry projection publishes it.
- **Receipts.** Each carried original keeps its phase (`retained_unsent`) and
  gains `$.late_context` (packet, packet instruction, admission time, state
  `delivered_as_late_context`). `input delivery ORIGINAL` shows it with the
  packet's phase and whether the session incorporated it. Packets are recorded
  in `late_original_packets`.
- **Never live.** An original with a receipt is excluded from the live delivery
  loop, from later packets and from owner recovery. A known-unsent packet is
  requeued with the same 15 s to 10 min backoff; an uncertain packet is never
  replayed.
- **Backlog.** The owner runs it once on the local socket:
  `--control CONFIG input late-originals preview [TOPIC]` lists what would be
  delivered (read-only, time and first line per message);
  `input late-originals deliver [TOPIC]` admits the packets and reports, per
  topic, how many originals were delivered. Repeating it delivers nothing
  again. Topics that are no longer enrolled or are not portable are reported
  and left untouched.
- **Size.** A packet stays within the portable packet limit; a very long
  message is shortened inside the packet (the original stays retained) and a
  very large backlog is split into consecutive packets.

## Owner retirement of an unsent original

An original that is held known-unsent can become obsolete before Gateway
delivers it (for example, a later original superseded it). The owner retires it
on the local socket, before any automatic path delivers it:

`--control CONFIG input retire-unsent INSTRUCTION_ID`

- **Owner socket only.** The Telegram `/stop` command path refuses it, like the
  other paired conversation input controls.
- **What qualifies.** A direct paired-human original (Telegram or web, routed
  or not) of the paired human, in `retained_unsent`, or `queued` with no
  execution ever claimed, with no native exposure: no native turn, no acceptance
  or other native or console receipt, no late-packet receipt, no failure
  certainty other than `not_submitted`, no native input receipt and no running
  execution. The session's native thread binding alone is not exposure.
- **Refused without change.** Anything possibly submitted, accepted,
  uncertain, already delivered as late context, another human's, a
  session-authored input or an unknown id.
- **Effect.** In one transaction the instruction becomes `cancelled` and gains
  `$.owner_retirement` (`reason: "owner_retired_unsent"`, `previous_phase`,
  `retired_at`). Nothing is deleted: the source, the conversation input and
  their history stay retained. The live delivery loop, owner recovery and the
  late originals packet select only `retained_unsent` (or `queued`)
  originals, so none of them delivers it again. `input delivery ID` shows the
  receipt with `next_action: none`.
- **Reply.** `{"instruction", "previous_phase", "phase": "cancelled", "reason",
  "retired_at"}`. Repeating the control returns the same reply.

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
  - a definite 429 on the reply;
  - a multipart reply whose second part's acknowledgement is lost (stays
    `uncertain`, the part is never repeated);
  - a worker that dies after the native write, before its outcome (retained
    with its certainty, one explanatory notice, never replayed).
- `tests/late_originals_io.py` drives the real binary: a pre-activation
  backlog delivered by the owner command as one packet (header contract,
  capture order, receipts, idempotent), a live original retained past the
  threshold delivered once as a late packet, and no replay after restart.

  In each case the reply arrives without a second human message, and the native
  submission happens exactly once.
- Rust tests:
  - `store::original_delivery`: candidate selection, capture order, cutoff,
    backoff and the three-stage status; Gateway failure before and after the
    native write (certainty, redelivery, collector reattachment); per-original
    publication proof (echo, notice, another original, another native turn,
    partial and lost acknowledgement);
  - `interaction::delivery_failure`: cause classes, certainty and the human
    notice text;
- `adapters/claude/console-forwarder-test.py`: refused post, lost
  acknowledgement, pending reply across a turn and a restart, multipart reply,
  complete replies inside a long turn published once each.
  - `terminated_writer_proof_requires_its_own_frames_and_acceptance`.
