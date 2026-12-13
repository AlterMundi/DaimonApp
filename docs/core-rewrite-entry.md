# The production entry of the new core (#Rewrite)

Status: built and tested in isolation (this PR); not deployed. Record
cg-361995bc. Decision (Nicolás, 2026-12-13): the migration does not go back,
so there is no backward compatibility; a new topic, #Rewrite, starts on the
new core with a context seed and continues the migration from there; the
other topics move one at a time later, without return, and topics on the two
engines must keep working together.

## What it is

`crates/daimon-entry` (binary `daimon-entry`, ~1,300 lines) hosts the new
core (`crates/daimon-core`) for the conversations the engine flag names
`new`. Today that is exactly one conversation, configured by key
(`CHAT:THREAD`). It reuses what exists and adds no new mechanism:

| Need | Reused |
|---|---|
| One owner from creation | The flag's owner record: `daimon-engine-flag STORE assign KEY new` (new CLI verb over the existing `FlagStore::assign`), refused once anything of the key is recorded |
| Telegram and DaimonApp reach the same owner | The old engine stays the only Telegram poller and DaimonApp backend; every one of its entry points already resolves the owner from the flag (M4) and journals the conversation's items for `new` |
| Ingress held while the entry is down, recovered there | The flag's ingress journal: claim, apply once under the transport's key, ack; reserved-and-unapplied items are applied again on start |
| Reply to the surface it came from | The core's return address; Telegram replies go through the M5 loopback relay (`scripts/m5/telegram_relay.py`, token in a file, only this chat and thread) |
| Requests across engines | The obligation ledger (ADR 0008, r8-r12) in both directions (below) |
| The harness | The Claude contract adapter (`adapters/claude-contract`, `sdk` profile), now also taking `--option effort=...` |
| First-turn context | The core's continuity seed (`select_harness(.., seed)`): given to the first native session only |

What it deliberately does not have: R2/R3 routes, handover holds, a way
back, direct Telegram polling, a web ingress, drafts and reactions (the
projection of a running turn), media reading (#1554), pool rotation.

## One writer

The entry refuses to start unless the flag names `new` the owner of its key
and no handover is open. The old engine never serves the key once the
record exists (its entry points journal instead of accepting). The record is
written right after the topic is created and before any human message
(runbook); `assign` refuses a key with anything journaled.

## Ingress (`src/ingress.rs`)

| Journal item (from the old engine) | Becomes |
|---|---|
| Telegram update in the home thread | Human original `tg:UPDATE`, author the Telegram user, answered in the thread replying to the message; media are answered with a note (#1554) instead of dropped |
| `/stop`, `/resume`, a stop typed in a message (journaled as a control) | The conversation's stop (ledger withdrawals first, review r11) or resume, applied once by the journal key |
| Instruction routed by the old general (DaimonApp selection) | The human's literal original `instruction:ID`; answered on the Telegram home (see Limits) |
| Session request of an old-engine conversation (`obligation`, `from`) | An original attributed to that conversation (never to the human), answered internally |
| Consultation return (`consultation`) | Closes the consultation once |

A transient core failure leaves the item reserved; the conversation's later
items wait (order kept).

## Requests across engines (`src/ledger.rs`)

- **Old asks new** (the Integradora asks #Rewrite): the old engine registers
  the obligation and journals the instruction (existing M4 code). The entry
  emits one ledger event per logical answer, classified by the shared rule;
  the old engine delivers it to the requester (existing code).
- **New asks old** (#Rewrite consults the Integradora): the old-engine
  conversations #Rewrite may consult are listed in `remote`; the entry keeps
  a retired copy of each in its core, so the core's `consult` controller op
  accepts them. Each open consultation becomes an obligation
  (`consult:<key>:<consultation>`, author `{"kind": "consultation"}`) and one
  journal item for the old engine with dedup `obligation:<id>`.
  **Old-engine addition (this PR, ~90 lines):** the old engine already
  retains such an item and hands it to a turn of the target conversation; the
  turn's prompt now names the obligation, and once that turn has ended its
  final answer (or "ended without an answer") is emitted as one ledger event
  (`answer_flag_obligations` in `src/app/telegram_ingress.rs`). The entry
  delivers the event: the consultation closes once and its return is a turn
  of #Rewrite; the receipt is the return original. A redelivery after a lost
  receipt finds the same return. A stop withdraws the obligation first; a
  later answer is receipted `suppressed:request withdrawn` and never read,
  also after resume.

## Evidence

`tests/core_journeys/j_rewrite_entry.py` (CI, with the release build of the
old engine): the exchange both ways with counts, a lost ledger receipt, a lost
journal ack across a restart (same native session, seed given once, next
message a literal human original), Stop/Resume with a return pending.
Results in the receipt `rewrite-entry-20261213.md`.

## Limits (follow-ups, none a contract break in the isolated runs)

1. **DaimonApp replies.** A message routed to #Rewrite from DaimonApp reaches
   it as the human's literal original, but its answer is published on
   #Rewrite's Telegram thread, not in DaimonApp's view of the routed
   instruction. Recording the answer as that instruction's delivery needs an
   old-engine write path (`interaction_deliveries` for a foreign answer).
   Until then the runbook tells the human to talk to #Rewrite in Telegram.
2. **A Claude-served consulted topic.** `deliver_flag_returns` hands the
   consultation to a turn with `interaction: None`; for a portable (Claude)
   topic that is the path #1576 fixes (SabioAstra, P0 r2). Until #1576 is
   merged, #Rewrite's `remote` list should name only topics that path
   serves, or the consultation waits until its deadline (the core then
   returns an expiry; nothing is lost or doubled).
3. Projection: no drafts or reactions; media not read (#1554); no pool
   rotation (one Claude config dir).
4. The entry's consultation deadline is configured (`consultation_deadline_ms`);
   an answer after it is receipted `suppressed:consultation expired`.
