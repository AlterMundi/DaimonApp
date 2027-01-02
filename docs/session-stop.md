# Stop and Resume

## One conversation

`/stop`, `/interrupt` or a typed stop order (`crates/daimon-engine-flag/src/stop_phrase.rs`) stops the
conversation where it is sent, and no other. It waits for `/resume`.

## Everything on this host, for a time (`/stop all`)

The person sends exactly `/stop all` in Telegram. Every conversation of the new
core on this host stops for 15 minutes, counted from the date of the message, and
then goes on by itself. The design was approved on 26 December 2026. It replaces
two others: the Stop of 2026-12-08, which held everything for 51 minutes, the
person's messages with it, until somebody released it, and left the heartbeat dead
for 17 hours (#1454); and the transaction of #1544, which never ran.

- **Switch:** `global_stop = "RELEASES"` in the Gateway's `[engine_flag]`, the folder of
  the core's releases. It is off by default. Off, `/stop all` stops nothing, not even its
  own topic, and says so. It is not to be switched on before every release that could
  serve reads the pause, the way back too. The Gateway asks that itself, once at its start
  and for 30 seconds at most (`RELEASES/current/scripts/topic/daimon-release reads-pause`):
  it is on only where each release of the folder has its answer by name, and that is that it
  reads a pause, or that it was proved to serve no Topic (`use` would refuse it). While one
  that could serve does not read a pause, or that is not known (a check that could not be
  made is not a no), the Gateway serves and the order stays off, and the answer to
  `/stop all` names those releases. Take them out of the folder and start the Gateway again. Where `current` is itself
  a release from before that question, it cannot answer: the order stays off, and is told as
  not known, with no names. An earlier release that is installed after that start is not seen
  until the next one; a Topic that runs it is told as not reached. The owner socket's
  `status` says how it is, as `global_stop: true|false`, and the app offers `/stop all`
  only where that is true.
- **Who:** the paired person alone, and only by their own message as the Bot API
  gave it. A forward, a bot, another allowed user, the owner socket, the app, a
  tool, a command, a session request or a repeated update writes nothing. This is
  the one exception to C10, and only for ordering and ending it: how it stands is
  read with `/stop all status` or `daimon-engine-flag STORE pause`. Any
  process of the same user can write that store, as it can everything else here; a
  row the Gateway did not write is told to the person at once. The order is written
  exactly: one slash, and no bot's name but this one's, which has to be known.
- **A being with no Telegram** (`telegram.enabled = false`) is ordered in the app, which is
  all its person has: by their own signed-in session, never by a device they enrolled, and
  with the same words. The answers, and what came of it, are in the app's general. Its order
  is the moment the Gateway first took the message, by the app's own id for it: the same one
  sent again, however late, is the same order, and it is taken only once its answer is kept. The word that it is they is the app's sign-in and not
  Telegram's: a process of the same user on the host could forge it, as it can any of their
  messages there. Where there is Telegram, the app still orders nothing.
- **Who reads it:** the person alone. Every answer that names topics or says how
  things stand, the later summary too, goes to their private chat with the bot, whose
  number is their own. Ordered in a group, the group reads only that it was answered
  in private.
- **What was written last counts:** each topic hands over its own messages, and one
  that is being made holds them, so an earlier message may be read after a later one.
  What the person wrote has one order everywhere: Telegram's date and then the number
  of the update, compared whole, also inside one second. The message, the pause and
  the `/resume` in a topic each keep theirs (`Order` in `crates/daimon-core/src/ids.rs`).
  What did not come by Telegram has the core's date and number, and counts as earlier
  than a message of the same second. Each `/stop all` and `/resume all` is decided once
  in one transaction of the flag store, and kept (`pause_orders`), also when it changed
  nothing: an earlier one that comes later, or the same again, neither begins nor ends
  a pause, and is answered with how things stand now. A `/resume` in one topic takes it
  out of the pauses ordered before it, and of no later one.
- **How:** the Gateway (`src/app/stop_all.rs`) writes one row, who and until when,
  in the flag store that the entries share. Each entry
  (`crates/daimon-entry/src/pause.rs`) reads it ten times a second, and before
  it serves anything, and gives it to its core
  (`crates/daimon-core/src/engine/pause.rs`). Nothing coordinates it, no input
  captures a number, and nobody has to end it.
- **What stops:** the turn that runs, what the harness runs by itself, and
  the goal's steps. Requests, returns, the heartbeat and alerts for a model wait in
  order. A command left in the background goes on and is named.
  The conversations that one keeps for its projects have no order of their own: each reads
  the one of the main conversation, and its turn is cut and goes on by itself. The notice is
  one, in the main conversation, and a `/stop` or a `/resume` there counts for all of them.
- **What does not:** what the person writes after the order is answered, in that
  conversation alone, in a turn of its own, however late the order or the message is
  read. The answer ends with one line: what was there before is paused, and until when.
  A step that had taken that message in is cut, and then the message waits with it for
  the end: nobody can say how much of it was done. The notice in the topic that its work
  was cut says so, once, also where a later pause holds what an earlier one cut. A harness that was
  let go to answer is not held again: what it left in the background may wake it, and a
  subagent that already ran beside such an answer goes on. The answer to the order
  names both, and what the harness of a project, which is still held, left running; where that
  harness cannot say it, that this is not known. `/stop` there ends the subagents. Notices and alerts for the person arrive as ever. Other hosts,
  other beings, services and the Gateway are not touched; the answer names the host
  it reached and claims no more.
- **No clock runs against anybody:** no commission is checked or goes to `blocked`,
  no wait expires, no goal is reported as failing for that time. Every date is later
  by as long as it stood still: a wait for "in 90 seconds" has what was left of them.
  Nobody adds up that time: whoever looks at a date asks the store how long the
  conversation stood paused since the wait began (`FlagStore::paused_ms`), so an entry
  that was down, a pause ended early or one replaced late cannot count it twice. While
  the store cannot be read, no date comes. The bounds of
  the heartbeat's lanes do not count it either, for a batch that waits there. A session
  that does not open is tried again as at any time, for that gives no work.
- **The end:** its date, also where nothing was running to see it. A clock that is
  set back does not lengthen it. A turn that was cut with an observed end is given
  again, once, saying that it was cut, and in a turn of its own, with what the same turn
  had and nothing else: never with a new message. The turn is marked so as it starts
  (`Turn::closed`), and until its end nothing is offered to it, or one answer would be
  that of both: what the person writes meanwhile has its own turn after it. A step of a
  goal gives no message again and takes messages in as ever, also the one after a cut. A
  turn that an earlier release stored has no mark and takes them in; that release reads a
  store of this one and leaves the mark out. One whose end is not known, as when its entry died before or
  after the order, stays uncertain, is told and is not given again. Requests between
  conversations stay open and go on.
- **`/stop` in a topic during it is a fence:** what the pause had cut there and began
  before that Stop is never given again, whether it was waiting, being prepared or
  refused by the harness, and no `/resume` brings it back. Before is by the numbers that
  the core gives to all that it makes, so a clock that is corrected changes nothing. What had not begun waits for
  the `/resume`, as after any Stop. One gate decides what may be given to the harness
  (`Core::gate`), each time that it is to be.
- **A chain that ran away** goes on after the pause. The remedy is that `/stop` in its
  topic, which outlasts the pause.
- `/resume all` ends it early for all, and `/resume` for one topic. Topics that
  were stopped apart stay stopped.

What the person sees: one message at once, and another when every entry has answered
or after 60 seconds. It says how many stopped, by name which have not yet, which
do not answer, which the order does not reach because their release does not read it
(also in the first message), and which have no process. Stopped is only what an entry saw end.

`daimon-entry rollback-check` holds a move to a release that does not read the pause
while it lasts, also when the order came with nobody serving the topic, and says
until when (`until`). `start-topic` waits for that and asks
again: it is no reason to leave a topic stopped.
The earlier release's own `start-topic` does not: a topic that `daimon-release use` sets back
to it in a pause stays here until the pause ends, and then crosses by itself
([core-rewrite-entry.md](core-rewrite-entry.md#one-pointer)).

## An operation an earlier release left

The old engine stopped all of a person's conversations with an operation that had
to be resumed. Nothing begins one any more. `/stop status ID`, `/stop resume ID`
and `/stop release ID` still serve one that is retained, and the rest of this page
describes it.

Stop first persists an owner-scoped admission fence and target snapshots.
Journal admission captures a durable ownership epoch before attachment downloads
or command preparation. Stop retires earlier epochs; queued/native-submission
paths respect the fence. Releasing it never revives an earlier input. New messages remain
journaled without native submission; uncertain already-transmitted input is not
replayed. Known held messages remain retained for an explicit human decision;
Resume does not secretly replay commands, expired question replies or input.

The finite coordinator runs outside model turns. Its subscribed-worker control
captures the actual before/after goal state, disables staged activation and
pauses only active goals. It requests physical interruption and observes native
inactivity and non-active goals. Native descendants are enumerated using the
installed protocol's ancestor filter, with complete bounded pagination and a
validated parent chain; foreign or incomplete ancestry prevents confirmation.
Descendant turns and active goals receive Stop controls too. Parent idle alone
never establishes child inactivity. These receipts certify selected native
sessions/descendants, not arbitrary detached host processes. Other maintenance
requires the relevant resource's own quiescence checks.

Resume verifies the unchanged authorized native binding and paused goal
definition. Only formerly active or already-staged goal intent resumes; already
paused/blocked/terminal goals retain their meaning. Ordinary interrupted work
gets a new explicit continuation using retained history, rather than replay of
its initiating prompt. The parent receives recorded child IDs and previous goal
states for recovery through native agent tools. Parent admission does not prove
child recovery; report child receipts separately.

Resume keeps the fence until every intended continuation has a native acceptance
or terminal receipt, or is explicitly unchanged. Queueing alone is not called
resumed. Partial/unconfirmed legs keep their state and are not retransmitted.
Restart retains the fence and marks interrupted coordination unconfirmed; it
never recreates native effects. A new Stop can supersede a previous resume,
invalidating its unadmitted packets. Independent maintenance holds are preserved.
`/stop release [ID]` explicitly removes this operation's fence without issuing
continuation or restoring goals; in-flight unknown effects remain unknown.

Coordinated interrupted work retains attachments and partial artifacts for
recovery. `/retry` refuses its old initiating prompt; use the operation's explicit
continuation. Removing retained files is a separately justified cleanup, never a
way to manufacture idle status.

## Maintenance restart and automatic continuation

After Stop reports `stopped`, `/stop restart [ID]` explicitly authorizes one
continuation after the service restarts. It does not restart the service or host;
the maintenance operator still performs and verifies that operation. Only
conversations with a previously active turn or active/staged goal receive the
restart and service-return notices. Previously idle conversations remain quiet.
Notices record attempted/delivered/unconfirmed status; an uncertain Telegram
send is not automatically repeated.

The receiving provider claims this persisted request once, on a later instance,
before effects. It validates the same bindings, holds and paused definitions as
manual Resume. Formerly active goals and ordinary interrupted turns continue;
previously paused/blocked/terminal goals remain unchanged. A second restart
never retransmits a continuation. A crash or validation failure keeps uncertainty
visible in Stop status, rather than manufacturing a successful resumption.
Startup without this explicit request never resumes sessions by inference.

## Owner-local invocation from any conversation

Configure an explicit private receiver binding, replacing placeholders locally:

```toml
[session_control]
socket_path = "/private/receiving-directory/control.sock"
human_id = 100000000  # replace with the receiving allowed human
```

The directory must be owner-only. The Unix socket is mode0600 and both sides
verify the peer UID; unsafe or already-live paths are refused. Request/response
sizes, connection time and concurrent client count are bounded. This is a
privileged owner-local interface, not a remote human-authentication endpoint.
Installing or reading a skill does not configure/start this listener.

The connect-only client uses the same receiving provider as Telegram:

```text
telecodex --control RECEIVING_CONFIG stop status OPERATION_ID
telecodex --control RECEIVING_CONFIG stop resume OPERATION_ID
telecodex --control RECEIVING_CONFIG stop restart OPERATION_ID
```

No command here stops everything. `all` and `stop all`, in any spelling, are refused
before any effect: on 2026-12-08 an agent's probe sent `{"command":"all"}`
expecting a listing and held every conversation for 51 minutes. A message
held by a retained operation is answered with its ID and the `/stop release ID`
and `/stop resume ID` commands.

It starts no bot or model. Invoking it from an existing native conversation does
not make an unregistered CLI/Hermes session an authorized target. Other bodies
need their own explicit binding and grant; unsupported harnesses remain
unsupported. AlterMundi/Skills owns the portable `session-stop` workflow.

Qualification uses locked text checks, real Unix/HTTP/WebSocket/SQLite journeys,
scoped restart/admission/goal/descendant cases and the existing affected goal and
merge journeys. Live human Stop-update-Resume and actual child recovery are
separate receiving acceptance evidence. Implementation: issue #68.
