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
| One owner from creation | The flag's owner record: `daimon-engine-flag STORE assign KEY new REPORT` (REPORT: [the gate of a move](ecosystem-capability-catalog.md#the-gate-of-a-move); new CLI verb over the existing `FlagStore::assign`), refused once anything of the key is recorded |
| Telegram and DaimonApp reach the same owner | The old engine stays the only Telegram poller and DaimonApp backend; every one of its entry points already resolves the owner from the flag (M4) and journals the conversation's items for `new` |
| Ingress held while the entry is down, recovered there | The flag's ingress journal: claim, apply once under the transport's key, ack; reserved-and-unapplied items are applied again on start. A pass whose reserved items cannot be read is aborted before any fresh claim (and no ledger work runs), so a reserved Stop is never overtaken; an item the host did not answer stays pending (review r4) |
| Reply to the surface it came from | The core's return address; Telegram replies go through the M5 loopback relay (`scripts/telegram_relay.py`, token in a file, only this chat and thread). A long answer is written by the core as ordered, Unicode-safe parts within Telegram's 4,096 UTF-16-unit limit (`daimon_core::segment`), each a delivery with the answer's destination and coverage and its own receipt, before anything is posted; the covered original settles only once every part is published, and a part is never reposted after a restart or an ambiguous answer (review r4) |
| What the person sees of their message (#1776) | A reaction on each human Telegram message, from the core's evidence only (`Core::surface_receipts`): 👀 received, ✍ incorporated (the harness's receipt), 👌 answered (published), 😴 held (retained unsent), 😱 failed (uncertain, reconciliation, unanswered), none when withdrawn; the old engine's vocabulary. "typing" in the topic every 4 s while a live turn that may speak works on a human's message (`Core::working`). Replies go first: a reaction or "typing" is written only in a pass with no reply owed, only on a chat idle for two pacing intervals (every write keeps one interval from the last), within 40 writes a minute of the bot account, every kind counted, at most 24 of them projections (so 16 places of every window stay for replies), coalesced to the latest stage; a final stage (👌, 😱, none) is owed until the entry records in the core that it is shown (`Core::surface_receipt_shown`), so a restart between the publication and the reaction loses nothing; the window and the hold of a 429 are shared by every entry of the same bot (`telegram_bot`, default one per flag store) in the flag store, so a 429 on any entry holds every write of the bot until it lifts (J13, F15). The relay lets `sendChatAction` only into its chat and thread, and `setMessageReaction` only on a message of `--human` in its thread that the flag's journal holds for the new engine, with one stage emoji or none. Journey `tests/core_journeys/j_reactions.py` |
| Signed conversation publications to the tribe (#1829) | The old engine's `[interaction.matrix_publication]`, with the same code: `crates/daimon-publication`, which the old engine's store (`src/store/matrix/publication.rs`) now also calls. With `matrix_publication` (surface, audience, signing custody, as in the Gateway) and `publication_socket` the entry serves an owner-only Unix socket (0600 in a 0700 directory, peer uid checked) that speaks the Gateway control socket's envelope and its `matrix publication` commands (`status`, `completion-status`, `commit`, `complete`, `inspect`, `confirm`, `retire`, `list`), the ones the Matrix body's `ConversationJournalTransport` sends. The journal is `publications.sqlite` in the entry's directory: the exact request is retained and its receipt body committed before it is signed, a repeat gets the same signed receipt, a conflict is refused, confirmed copies retire a day after their deadline (one that the app does not show yet stays: a release before #2155 does not know that, so before going back to one, `conversation_matrix_publication_owed` has to be empty) behind a fence that never lets a retired request back, pending ones stay pinned (4,096 parts, 64 MiB). Its binding is the paired human, the conversation and its current core session. A new publication is refused while the human's Stop or a handover holds the conversation, decided in the same step as its commit, never from an earlier read: the entry takes the conversation's direct admission in the flag store (refused while an earlier item such as a Stop admitted while the entry was down waits in the journal, or a handover is in progress; held, it keeps a handover from reaching rest), then reads the core's Stop, holds and current session and commits on the host's thread. Before the start gate opens (every Stop the journal held at start applied) nothing new is committed. A repeat still gets its receipt, and receipts, confirmations and the list are served throughout. A durable publication hold, independent of the flag lease (#1829 rollback): `daimon-entry publication-hold <config.json> status | acquire|drain|close|release CUTOVER_ID` places, switches or lifts the journal's own attributed hold in `publications.sqlite`, with the entry running or not, and prints it as read back. It survives a lapsed handover lease and a restart, leaves the conversation where it is and its ordinary inputs flowing, and is checked inside the commit's transaction: `closed` refuses every new part, `drain` admits only a completion of a pinned group's missing part, and repeats, receipts, confirmations and the list are served throughout. Only the cutover id that placed it changes or lifts it; an absent hold releases as success. Across releases it fails closed: the table exists only in the standalone journal, with a trigger that refuses the insert of any part the hold forbids, so an entry of an earlier release that knows nothing of the hold (147b6866, review of #1862) is refused and adds no row; `daimon-entry rollback-check` names a hold as a blocker, and a hold is never released to let a downgrade through. Unit tests over a real core host and flag store: a Stop, a handover hold and a session renewal between the read and the write, a pending startup Stop, a begun handover, and admission staying closed under the publication hold after a handover lease lapses and the journal reopens. Journey `tests/core_journeys/j_publication.py` (P5: the hold across releases; with `DAIMON_PREVIOUS_ENTRY` the earlier entry is refused by the journal) |
| The conversation in DaimonApp and the Mini App (#1827) | The paired human's integrator stream, the one the dashboard already reads (`integrator_stream` in the old Gateway's store, `GET /api/gateway/v1/stream`). With `app_stream: {"store": PATH}` the entry writes what the paired human saw in the topic into that table: the people's messages posted there and their phases (one row per attempt's turn, so a retry is not folded into the refused turn), the answers and notices posted there for everyone or for that human, and the running and final status of the turns that serve or answer them, under the session of the conversation's key that the paired human created and may still use (the dashboard's own binding), with its own source names (`core_originals`, `core_deliveries`, `core_turns`). What a peer wrote over Matrix is there as the peer's (role `peer` and its author), once by the message's own id: each mail that the heartbeat brings, without the batch; each answer to a request that a batch brings (one that the conversation reads with its own tools has no row, and is seen in the Gateway's card: #1787); and a Tribu request, with its phases. The app shows one card of what the Gateway presents too. What the being itself sends over Matrix, to the tribe, to another being or to its other bodies, is there too: with `matrix_publication` set, the echo of each send is one `notice` with `sent: "matrix"`, whole once its parts are committed, under the send it echoes (`HUMAN/CHAT:THREAD/matrix:SHA256`); it names no turn, answers nobody and completes nothing. The core of the conversation has its words first, as a notice already published (`m-SHA256`), and the row names it in `delivery`. Each part committed while both settings are on is owed to the app, in `publications.sqlite`, until its row is there: until then it is not retired. What was committed before does not come. Nothing internal is copied: no session, module or consultation original, no return to a conversation, no part for another human, no turn that serves only those; a topic session without the human's binding gets no row. A reply is written only once Telegram acknowledged it (or the human settled it as seen): a pending, sending, uncertain or dismissed one is not. Files both ways are named in `doc.files`, and their bytes staged beside the flag store (30 days and 5 GB for each host, swept by every entry once an hour, but one that a row names has a second name in `FLAG_STORE.kept`, the same bytes and no copy, for as long as its row: no release sweeps that folder, and the entry says so where it is more than 5 GB); a text over 4000 characters says `doc.cut` and is whole in the column `whole` of its row, which an earlier release ignores ([client API](gateway-client-api-v1.md)). Each original is answered by its own publication receipt (the last part of its answer acknowledged), in a status of its own (`ID:answered:TURN`), or ends as the person settled it by hand (`by_hand`, #1861): seen, or not confirmed; for these sources the workspace completes an original by that status alone, never by a later reply, a shared turn or a notice. What a turn says while it runs is written as soon as Telegram has it, as a `progress` reply with its turn, which answers nothing; it stays as it was written when it proves to be a part of the answer, and an answer with the same words is not written again. A step of the goal is told to run from its start. A reply carries its turn only when it answers or is such a one, and nothing that changes after it is written (the originals it covers can grow when a steer is acknowledged late), so a restart replays it without conflict. One sequence keeps the app's cursor, pages and topic filter unchanged; the workspace reads the phases and turn statuses as it reads the Gateway's (`dashboard/web/integrator-stream.js`). Every key is scoped by the human and the conversation (`HUMAN/CHAT:THREAD/LOCAL`), since each core counts its own ids from 1 and the table's unique `(source, key, kind)` spans every topic. A row found as it is, is a replay (a restart writes the history again and adds nothing); a key holding something else is a conflict, logged and not taken as written. Only ids of this core's own id space are written: what a handover translated from the old engine is already there under the old engine's sources. A DaimonApp original and its `web` answers are the Gateway's rows (#1785) and are not written again. No table the Gateway acts on is touched, and the store is never created. The stream starts where it was switched on (`stream_point.rs`): the first start with `app_stream` writes one record in the core's own store, before the first row: whose stream it is (`HUMAN/CHAT:THREAD/`, as the keys), the core's id sequence at that moment and what was open then (messages not finished, deliveries not acknowledged and the other parts of their turns). No clock is part of it. What was settled before is never written, since the table's one order would show it as the app's newest rows; it stays readable in the topic and in the core's store. A late answer always comes with its question. The record stays while `app_stream` is absent, and under an earlier release, which ignores it, so what happened meanwhile is written when it is set again; an earlier release must not be given `app_stream` itself. **Going down to a release without this record (`core-8c0c6da3`, `core-9b2baaab`, `core-4e1aa22a`) therefore means removing `app_stream` from `entry.json` first, before the earlier binary starts**: it keeps the record but does not follow it, and with the option on it would write the whole history as the app's newest rows. Set it again after coming back up. While the record cannot be written or read, or the app's store cannot be read at the first start, nothing is written and it is tried again. The conversation serves meanwhile, and everything the core commits from then on takes the record along in the same transaction (under a second key, `mark-owed:app-stream`, if the store refuses that row alone), so a restart never takes a later start in its place. A store that refuses both rows and still takes the work serves too; only then could a restart miss what was answered before it, and `/v1/health` says the record is not written all that time. A record that is not valid, that is of another conversation (a directory used again, or copied), or that is missing while the app already has rows of the conversation is never read as a first activation: nothing is written until an operator decides. `/v1/health` says so in `app_stream` (`ok: false`, `writes_nothing`), and also what the app's side lacks: no session of the topic yet, or one that belongs to someone other than the paired human, whose owner is never changed from here (#1917). The conversation serves meanwhile. The way out is `daimon-entry app-stream <config.json> --again after-last --reason TEXT` (what is newer than the last row the app has, and the rest of what it shows) or `--again here` (only what comes and what is open now); without `--again` it says how the stream stands (`POST /v1/app-stream`, `control_secret`). An entry whose stream was already on under a release without the record needs `--again after-last` once. Rollback: remove `app_stream` from the entry's configuration, before going down to an earlier release; any repair of rows is scoped to the proven affected `HUMAN/CHAT:THREAD/` keys, never by source alone. Until #1787 gives the app a reader of the new core. Journey `tests/core_journeys/j_app_stream.py` |
| A being with no Telegram | `app_home: "CHAT:THREAD"` (the general of the app) in place of `telegram`: exactly one of the two, `app_stream` with it and `relay_secret` never. The being has no relay, token or poller, and its entries ask nothing of Telegram. **Out**: what a conversation says goes to that home as a `Surface::Web` delivery, by the way answers in the app already went (`gateway.rs`: handed to the Gateway through the flag store, once by its id). That is where notices, the closing notice of a move and the answers of commands go too. **In**: the Gateway's journal, as ever. The author is who the Gateway authenticated, and only the paired person has their trust. **The page**: what the person wrote in the app is written in the stream too, under the app's own id, with its turn from the start and its end (`working` through the whole turn, then `done`), so it is there after a reload; what the Gateway already shows itself (voice, a message sent on to a Topic) only gets its state. **Topics it creates** take their number from `FlagStore::local_topic`, one counter for every entry and the Gateway, once the Gateway said which numbers are taken (`local_topics_until`): until then a creation waits. A rename is the name at once; a Topic has no icon there. **The human identity** has a `web` identifier (the Gateway's number of the person), and a `human:CLIENT:ID` of any of its identifiers is that same reader (`matrix_publication.audience`). **The Gateway** says that number itself (`say_last_topic`), and takes its own from the same counter; a Topic that the general opens for a message of the app is born on the new core where that takes new ones, as one opened in Telegram; a message of the app begins the move of a Topic, or of the general, as one of Telegram does (`moves_from_app`, for every being); a file of an answer is named by what shows the answer, and the page reads its bytes from the flag store; and `/stop all` is ordered in the app ([session-stop.md](session-stop.md)). Not there yet: the draft of a running turn (#1787): each completed text comes whole. **No way back**: no release from before `app_home` serves such a being ([runbook](runbooks/core-rewrite-switch-on.md#5b-update-every-topic-and-go-back)). Journeys `tests/core_journeys/j_app_only.py` and, for Topics that open and move by themselves, `tests/core_journeys/j_app_topics.py` |
| Topics a conversation creates (#1778) | The controller's `create_topic {name}` (an MCP tool), from any turn of the conversation, with no human original: the core records the creation at once (`requested`); the entry, after every reply owed and within the same pacing, bot budget and 429 hold as a reply, marks it `creating`, posts `createForumTopic` in its own chat through the relay, records the new topic's owner as the new engine in the flag store (`assign CHAT:THREAD new`) before the conversation hears of it, and reports `created {thread}`; a refusal is `failed`, a lost answer (or a restart while posting) is `uncertain`, never posted again. A Stop withdraws a creation not posted yet; one being posted keeps its answer, except that an answer proving it was never posted (a 429, no connection) withdraws it then, a Resume in between included. On a start the writer waits until the ingress has drained the journal and applied every Stop in it, so it never posts ahead of a Stop admitted while the entry was down. However it ends, the conversation is told once with a message of the core. The relay lets `createForumTopic` only in its chat, with a name and an optional icon. Its entry opens by itself where that is switched on, and there its name is registered with its owner, so a conversation can ask it by name at once ([below](#a-topic-that-opens-by-itself-1778)); where it is not, it is a host step (a state directory with `entry.json`, `mcp-servers.json` with DMK for the topic's harness ([below](#dmk-of-a-topic-one-body-per-harness)) and `relay.env`, its two units ([below](#the-entrys-units)) and its door, and the door in the Gateway's `[engine_flag] doors` while the old engine runs). The paired human's `/topic [NAME]` asks for the same creation. Journeys `tests/core_journeys/j_topics.py`, and O14 of `j_topic_open.py` |
| Files a turn made (#1555) | Deliveries of the core after the text (A.3, *Files*): a PNG, JPEG or WebP up to 10 MB as `sendPhoto`, a video as `sendVideo`, a sound as `sendAudio`, anything else, or one of these that is refused (400 or 403), as `sendDocument` (a POST of its own, under the pacing and the bot's budget), through the same relay, which lets an upload only into its own chat and thread. A lost answer leaves the file `uncertain`: told, never sent again by itself. Journey `tests/core_journeys/j_files.py` |
| A goal that outlives a restart | The core's goal and its pre-continuation check (B4). A goal continues only when the harness's stop hook asks, and no stop hook outlives the process: so when the core opens (an upgrade, a crash, an idle-gated restart), and when a worker that served goes away on its own, every active goal is marked to be resumed by the core itself. Once the session's new worker has opened and the conversation is idle (no turn, nothing queued), the core runs the same check a stop hook's request gets (paused, cleared, stopped, held, fenced, braked or a human message pending: no resume; held or busy: it waits) and starts a turn of kind continuation with the prompt the kit gives a granted continuation, `Continue working on the goal: OBJECTIVE` (now one function, `contract::continuation_prompt`), authored `core`, answered at the conversation's home. Once per idle period: any turn that starts (a queued message, a continuation the stop hook asked for) takes its place, a request beside it is refused as busy, and the loop brake counts it as any continuation, so restarts are no way around the brake. Refused before work it is tried again after the core's retry backoff (or the reset); a Stop drops it. A harness that declares no native goal (every ACP route) has no stop hook that asks, so there the same mark is set again after each completed turn: one continuation per completed turn, through the same check and the same loop brake, until the goal is done, paused, stopped or waits. A goal of an earlier release, which never ran there, does not start by itself (`Goal.decided_at` is absent): `/goal` says so, and `/goal resume`, a new goal or the session's own `goal_resume` starts it. With no worker running the core cannot tell such a harness: `/goal` says that, and `/goal resume` is taken all the same and has its effect once the worker is back. A turn that did not complete is not followed that way. A refusal before work is tried again as above, and one the quota cut after work waits for a person. One that was cut with nobody knowing how far it got (the entry and its harness died together, say) is never given again, whoever asked for it, the person or the goal: the person is told, and once a new worker opened the active goal gets one new turn, the core's own, whose prompt also says that the turn before was cut, how far it got is not known, and to check before repeating anything with effects. A stop hook that asks first is refused (`waiting`), so that this turn comes first. It counts for the loop brake. Two cuts in a row with no finished step of the goal or turn of the person between them stop the goal, told once (`Automatic.cuts`): only a person lets it go on, with a message or `/goal resume`. The notice names the goal the cut step was for (`Turn.replaced_goal`, when another took its place) and says that a goal goes on by itself only when it does: not when it waits, is paused, stopped or held. A turn that a module or routine attention asked for is not one of these cuts: what bounds those is the hold for three automatic turns in a row that failed (#1833), which then tries one thing at growing intervals. Going back to an entry from before this rule: a goal whose person was told that it goes on by itself waits there until somebody writes; `rollback-check` names it in `notes`. Production journeys `tests/core_routes/topic_rows.py` L and K (a cut). The mark is not stored: the next open derives it again. Tests `crates/daimon-core/tests/goal_resume.rs`; journey `tests/core_journeys/j_goal_resume.py` |
| The one report of a being's day (`daily_report`) | What the being's memory (DMK) brings after its last sleep, once a day: `daimon-engine-flag STORE admit CHAT:THREAD old owner_socket return KEY '{"module": "daily_report", "dedup": KEY, "wake": BOOL, "text": TEXT}'`, KEY naming the being and the day. Only from `owner_socket`: by another way it is an ordinary return, with nobody to show it to. `wake: false` (nothing to judge) is a notice in the conversation and starts no turn. `wake: true` is a routine turn, which lifts no goal's brake and ends no wait, and its answer is shown in the conversation. Without `wake`, or with something else in it, it is refused and logged. The same KEY again does nothing, also after a restart, for as long as the journal keeps its row; once compacted it would be taken as new, so who brings it keeps what it sent. An entry of an earlier release takes both as a plain return, whose answer nobody sees: bring it only to an entry that has this. A notice does not open a Topic that nobody wrote in yet. Journey `tests/core_journeys/j_daily_report.py` |
| What a module tells the person with no model in between (`notice`, #1787) | `daimon-engine-flag STORE notice CHAT:THREAD DEDUP TEXT`, in the family of `alert` and different in its `kind` alone: the entry says TEXT (4000 characters at most) as a notice of its core in the conversation's home, and no turn begins. The same DEDUP is told once. Each is told in one way, and which one is a fact of the flag store, settled in one transaction: the entry takes it from its journal before it tells it, or who wrote it takes it back with `notice-withdraw CHAT:THREAD DEDUP` while nobody took it, which also works with the entry down. One taken back left the journal, so no entry tells it, also of an earlier release, and only after the answer `withdrawn` may it be told in another way. `STORE identity` says which store this is, or `null` where there is none, and makes none; `STORE of IDENTITY COMMAND …` does the command only there: with another store at that path the answer is `{"state": "another_store"}`, with none it fails, and nothing is made or written. What writes, and `notice-state`, look at it again in their own transaction; the other readings look only as they begin. The three commands (`notice-state` only reads) answer `{"state": ...}`: `written`, `withdrawn`, `none`, or, by the entry's `door` once it took it, `pending`, `delivered`, `dropped` (a person dismissed it) or `in_doubt`, which nobody sends again; `taken` is that the entry has it and does not say more now. One that is `taken` cannot be taken back, also where the entry ended before telling it: it tells it when it is back. A release that does not know it would begin a turn with it. So while one that may come to have it does not know it, `notice` writes nothing and says which (`installed.rs`, as with what is heard): who would write it tells it in another way |
| What a microphone heard that calls the daimon (`heard`, #2189) | The module that listens gives it to the being: `daimon-engine-flag STORE heard [CHAT:THREAD] DEDUP '{"text": TEXT, "place": PLACE, "microphone": NAME, "at": MS, "seems": WHO, "sure": 0..1}'`, by the door of `alert`; `seems` and `sure` may be left out. `text` has 4000 characters at most, each name 80 in one line, `at` is when it was said, and anything else is refused. The same DEDUP is given once, as with an alert; the same one given by another producer is another, whichever comes first, and no id is kept for anybody: who gave each one is read from the row itself and from the original (`ROW` of `crates/daimon-engine-flag/src/heard.rs`, `Producer` of the core's model), where what the ledger says of a request is a third one. Nothing is taken, whoever is named, while it may end in a release that does not know it, and the command says which one (below, *A release changes what an earlier one would read wrong*, 6). Only what calls the daimon comes this way; the word that wakes it is the module's. Its author is the module, on somebody else's words, whoever it seems to be: a routine original, which approves, stops and lifts nothing. It is conversation and no notice: every client shows it as a message that comes in, with where and when it was heard (`core_originals`, in [the stream](gateway-client-api-v1.md#integrator-stream); in Telegram by `copies.rs`), and its answer goes to the conversation's home. The turn, `history` and the record after a compaction say where it was heard, and the turn that it may not be the paired human who speaks. It reads that the answer is said aloud there, as it is written, to whoever is there. What it asks another conversation carries, by the core's own record and at every hop, that it was asked on something heard, and whoever is asked reads that it is not the authenticated word of the person, and to ask them in writing for what is not harmless; a turn that the person wrote into as well says it too, until they write again. With no CHAT:THREAD it goes to the conversation that receives what comes for the being and names none, which `daimon-engine-flag STORE receives CHAT:THREAD HOUR DAY` writes, with how many may be heard there in an hour and in a day (`receives` alone reads it); until it is written there is none, and it is refused. Only there what is heard is no turn of the loop brake: the command counts it as it comes in, and past the limit it is kept, shown as kept, and the conversation says so once, until a person writes or something is heard with room again. In any other conversation each of these turns counts in the brake (`automatic_limit`), since the microphone may hear the answer: past it the next one waits, the brake's own notice says so, and a person's message lets it go on. Its answer: `daimon-engine-flag STORE heard-answer CHAT:THREAD DEDUP AFTER WAIT_MS`, by the entry's `door`, gives what follows the piece AFTER (0: the first), as soon as the conversation has it: `{"state": "piece", "piece": N, "kind": "text"|"notice"|"file", "text": TEXT}`, or `{"state": "finished", "as": "answered"|"no_answer"|"stopped"|"dismissed"|"failed", "pieces": N}`, both with exit status 0. It waits once, on the core's own wake, 60000 ms at most, and then says `{"state": "not_yet", "as": "not_here"|"waiting"|"held"|"working"}` with exit status 3; 1 is that it could not be asked. What is heard together is one turn: what waits begins it together, and what comes while a turn on nothing but heard things runs joins it, whatever its place and microphone, which are never compared; each keeps its own. It never joins a turn of a person, a module or another conversation, nor one that a person's message joined: there, and where the harness takes nothing into a turn that runs, it has the next one. Each counts in its limit as one. The first has the answer, and for the others `heard-answer` says `{"state": "joined", "with": DEDUP}`. Who reads the answer aloud says what was heard of each piece: `daimon-engine-flag STORE heard-receipt CHAT:THREAD DEDUP PIECE spoken`, `not_spoken`, or `cut TEXT`, where TEXT is its beginning, spaces aside, and an estimate by time. It gives `{"state": "recorded"}`, or `"already"` if it was said before; another outcome for that piece, or a piece that is not there, is refused with exit status 1. It opens no turn and counts in no limit. Once the command returns, the next thing that the model reads there begins with it, once, whatever that is, also what joins a turn that runs; the app has it as a status of that reply. A piece with no receipt is not known, never heard (`crates/daimon-core/src/engine/aloud.rs`). An earlier release opens a store that has them, and reads one still queued as a module's. Journeys S30 to S32 of `tests/core_journeys/j_app_stream.py`, D10 of `j_direct.py` |
| Requests across engines | The obligation ledger (ADR 0008, r8-r12) in both directions (below) |
| The harness | The Claude contract adapter (`adapters/claude-contract`, `sdk` profile), now also taking `--option effort=...` |
| A conversation of the old engine, moved in place | The new core's steps of R2 (`src/handover.rs`), taken by the entry itself from the engine flag. Below, "Handover" |
| First-turn context | The core's continuity seed (`select_harness(.., seed)`): given to the first native session only. A start that finds the conversation created but with no harness (the process died between the two commits) binds it then, with the seed; a bound session is never selected or seeded again (review r4) |
| A native session the provider no longer takes | The same seeded session change a harness change makes, on the same harness: `Core::renew_session(.., by, reason, seed)` opens a new session at a new revision with the continuity seed (or a given one), archives the old one read-only, journals `session_renewed {previous, session, by, reason}` and tells the human why. The one session-change path a harness switch takes too: only wholly at rest (`Core::check_renew`: no live turn, no stop settling, no worker told to end and not seen to, no turn a lost worker left, no exposure unanswered for, no check out, no background work the harness reported), never under a handover hold, never queued; the previous session's worker is ended and its end observed before the new session opens (`Host::renew_session`, waiting up to 20 s as a switch does; when its end is not observed nothing is renewed and that worker stays accounted for until it ends). An active goal is carried across with its next continuation: it moves, active, at the new revision with a wake no turn took and its brake, and the core takes it up once the new session is idle (after what is queued, under the same check as any continuation; a pause, a wait, a refusal's retry and a Stop hold as before). In the production entry it waits, too, until nothing of the conversation is left in the journal (`CoreConfig::ingress_gate`, `Core::ingress_accounted`, read on the host's thread): a human message already journaled, also one whose voice is still being written down, and a Stop journaled before then always go first. The hold is not stored: a restart rebuilds it for every active goal it recovers, since the entry replays its journal beside the recovered workers. The operator asks it of the running entry, never through a human's command: `daimon-entry renew ENTRY.json --reason TEXT [--seed-file PATH] [--session ID] [--leave-out FROM-TO,FROM-]`, or `POST /v1/renew {reason, session?, leave_out?}` on the status port with `Authorization: Bearer` and the secret in `control_secret` (a file of mode 0600; without it no control is served). Every field is a string and any other field is refused (400). A seed travels one way only, as a file: `POST /v1/renew-file {reason, seed_file, session?}`, an absolute path the entry reads itself, a regular file of its user that only its owner can read or write (no group or other bits, not a symlink, not a FIFO), UTF-8 without NUL, not blank, at most 4 MiB; a `seed` in a request body is refused. `--seed-file` checks the file as the entry will and always asks `/v1/renew-file`; an entry before this route answers it `404` and the command stops there (exit 1, nothing renewed), never sending the seed another way. `tests/core_routes/renew_seed_compat.py OLD_TARGET NEW_TARGET` checks that against a real earlier entry. `session` (the one `/v1/observe` showed) makes a request sent again renew once. Tests in `crates/daimon-core/tests/session_change.rs`; journeys `tests/core_journeys/j_renew_session.py`, `j_session_change.py`, `j_switch_harness.py` S4-S8 |
| The owner's session controls | `daimon-entry sessions ENTRY.json...` lists the sessions of the conversation, archived ones too: ids, harness, state, turns kept, and whether each can be bound; no text of the conversation. `daimon-entry cd ENTRY.json PATH [--session ID]` moves the session to another directory (`Core::relocate`) and waits for the harness to confirm, which has as long as for any other start; one that it refuses or does not confirm stays where it was, and `cd` says so. With something still running (a turn of its own, a subagent, a command in the background) it is refused and names it: nothing is closed, and nothing waits to be done later. `daimon-entry bind ENTRY.json --to SESSION --reason TEXT [--session ID]` goes on with the native session of an archived session of this conversation (`Host::bind_session`), the repair of a wrong renewal or switch. It is the same session change as a renewal: only wholly at rest, the previous worker seen to end, a new revision, the human told; and at rest is, here, also with no goal set. One step in one commit, so there are never two writers. The core's event log keeps it (`session_renewed`, with who, why and `bound`). The replaced session stays archived by name, and binding it undoes this. The rule: an archived session never resumes by itself; only this explicit word of the operator, at rest, brings it. The bound session's next prompt carries the Gateway's record of what it missed and names the session that served meanwhile. Refused, with the way out: a session of another conversation or that never opened, one of another harness (switch first), one that worked in another directory (`cd` there first; a session archived before its directory was kept has the one the conversation is in until its first move). A native session this conversation never had is not adopted, since another writer may hold it: it comes in by the move of its own conversation, and the refusal says so. The same as `POST /v1/sessions` `{}`, `/v1/cd` `{workspace, session?}` and `/v1/bind` `{to, reason, session?}` with the `control_secret` bearer, attributed to the operator. Tests `crates/daimon-core/tests/bind_session.rs`; journey `tests/core_journeys/j_sessions.py` |
| A conversation moved to another harness, and back | `Core::switch_harness(.., harness, by, reason, seed)`: the seeded session change of a harness change, for a bound conversation, attributed and with its reason: a new session of the other harness at a new revision with the continuity seed (or a given handoff), the old one archived read-only, the goal moved, the human told; journaled as `harness_selected {session, previous, by, reason}` (the added fields are optional, so an earlier release reads the event as before). Only wholly at rest (no live turn, no stop settling, no worker told to end and not seen to, no turn a lost worker left, no exposure unanswered for, no check out, no background work the harness reported), never under a handover hold (the checks of a renewal: one session-change path); refused for the harness it is on. An active goal is carried across with its next continuation, as by a renewal. The previous session's worker is ended and its end observed before the new session opens or anything is offered or sent again (`Host::switch_harness`), waiting up to 20 s for that end on the host's thread, so nothing restarts the worker meanwhile (a tree of processes such as Antigravity's can take longer than the 2 s of an ordinary end); when its end is not observed by then nothing is switched. Nothing of the queue is lost or left on the archived session: what is queued is offered to the new session; what the previous harness refused before work (kept until its reset, e.g. its quota) is offered at once instead; what is of unknown outcome there (uncertain, reconciliation, unanswered) is never replayed on its own, only when the decider names it in `send_again` (refused whole if one named is anything else), and the event lists it as `sent_again`. Each is offered once. Switching back opens another new session: an archived native session is never resumed. Read-only handoff tools for a conversation that cannot write its own: `scripts/core_native_transcript.py export|verify` (the archived native transcript as Markdown in the workspace) and `scripts/core_handoff_seed.py` (the seed: identity seed, goal, the previous harness's last summary, the newest turns verbatim, what comes next, pointers). The entry holds one adapter per harness: `adapter` for `conversation.harness`, more in `adapters` (`{"codex": {program, profile, args, mcp_servers, plugins}}`); a session runs the adapter of its own harness, so the switch needs no restart and switching back is the same call. Skills go with each adapter: a harness that takes the owner's plugins (Claude, Antigravity) gets the shared catalog as `--plugin-dir ~/.agents/skills` (the catalog itself; its parent is left out as holding no skill); Codex takes no plugins (its adapter refuses `plugins`, so a start with them is refused, never silent) and loads the same catalog natively from `$HOME/.agents/skills`, so its adapter runs with `HOME` of the catalog's owner. The operator asks it of the running entry: `daimon-entry switch-harness ENTRY.json --harness NAME --reason TEXT [--seed-file PATH] [--session ID] [--send-again ID,ID] [--leave-out FROM-TO,FROM-]`, or `POST /v1/switch-harness {harness, reason, seed_file?, session?, send_again?, leave_out?}` (the last one, when its person asks that stretches of the conversation be not carried on, each from a moment to another or until now, in milliseconds since 1970: what was said in them is left out of the record given back after a compaction and of the `history` tool, which says how much it leaves out, and shows then no text that a session began with, since it may quote it; kept in the same operation as the change; nothing is deleted, and a turn that is named is still read) with the `control_secret` bearer. A harness with no adapter in the running entry is refused (409). The handoff is read by the entry from `seed_file` (absolute, owner-only, regular, UTF-8, at most 4 MiB; the rules of #1838's `/v1/renew-file`). The author is always the operator (a field or flag naming a human is refused: a person's decision is never written from the operator's credential); the first binding, from configuration, is recorded with no author. A start whose configuration has no adapter for the harness the conversation is on is refused and switches nothing (never a silent switch at a start); `rollback-check` names a conversation on another harness than `conversation.harness`, and the `adapters` setting (and the base context settings `body_orientation`, `doctrine`, `dmk_writer`, `display_name`, `embodiment_label`, `labels_registry`, `human_identity`, which an earlier release refuses). Tests `harness_switch_*` in `crates/daimon-core/tests/invariants.rs`, `switch.rs`; journey `tests/core_journeys/j_switch_harness.py` |
| The session's own goal (Nicolás, 2026-12-22: "necesito a #Ratios manejando su goal como un campeón con total independencia") | The controller tools `goal_get`, `goal_set`, `goal_pause`, `goal_resume`, `goal_clear` and `goal_wait` work from the session whatever the goal's state, a paused one included, whoever paused it, from any turn of the conversation (a human's, another conversation's request, a continuation, a background return) or outside any turn. Each change is recorded with its real author (the conversation) and shown to the human in the conversation once ("The session resumed the goal (revision N). Objective: ..."): visibility is the control, not permission. A goal the session sets or resumes goes on by the one rule below (the core's stored wake, the stop hook taking it if it asks). Resuming a goal the loop brake stopped does not reset the brake's counters (the arbiter's rule): the human is told the brake still holds it. Kept: the human's Stop of the conversation holds every change until the human's `/resume`; another conversation's goal is the next row. Every refusal names its way out (the kit's text): see the goal states below |
| Another conversation's goal (contract 1.21) | The same tools with `conversation` (a name): `goal_set`, `goal_pause`, `goal_resume`, `goal_clear`. The change goes as a consultation with a typed `goal_change`, by the direct requests below (`ask_outside`): the entry of the other conversation applies it with no model turn, shows it once in its topic ("#Alpha set the goal of this conversation (revision N). Objective: ..."), records the asking conversation as its author, never the person, and what came of it returns to whoever asked as one message. **Who may**: every conversation of the person's, on their message or goal or on its own, by their standing grant (the old engine's `goal_delegations`, scope `owned_sessions`, held per person: 99 changes from 5 topics to 16). Visibility is the control: each change is shown in the topic it changes and is in the core's event log (`goal_changed`, with `by`). `coordinates: false` in an entry's configuration takes it from that conversation, only by the person's decision: it then needs their message or goal behind each change. On somebody else's words (another person's, or what the person forwarded) it is refused `no_authority`: in their turn, in the return of what was asked for them, in every later turn, the goal's own included, and outside a turn, until the person writes in that conversation, or another one asks it something on a message of theirs. What they do with its goal does not lift it, and `/goal` says so in its answer. A turn that heard the person and somebody else, in either order, counts as somebody else's: the person's next message, in a turn without the other's, clears it, and the refusal tells the model so in a sentence it can pass on. What was asked for them keeps their authorship (`Consultation.effective_author`), also in the conversation that was asked, of this entry or another (`Author::Session.words`); `Consultation.also_for` where the person's message was in that turn too). So does an answer: one made while whoever was asked acted for somebody else is received as theirs (`Consultation.answered_for`; in the ledger, `"words": "another"` in the event), also when it joins a turn that the person opened. **Known limit**: the entries of core-a8237b88, core-e2451a5a and before, and the old engine, neither write nor pass on that mark. After one hop through one of them (a mixed fleet, or a rollback of one entry) a request made for somebody else reads as the asking topic's own, and may change a goal. **What stays**: a goal the person paused is not resumed, replaced or completed by another topic, and nothing changes in a conversation the person stopped; the answer says why and how the person lifts it. **The one exception**: the entry with the `general` role resumes a goal the person paused when the turn that asks reads their own messages and nothing else: with another conversation's answer or a batch in it, whichever came first, or in a turn of the general's goal, it is refused, and their message is given to the general again, alone and with nothing steered into it, in the next turn, once per message (`Original.again`, `Consultation.shared_turn`; the declined report carries `person_paused_at`). That turn is told that only the resume is left, and the core refuses its other tools there, `goal_get` of another conversation too; it is given what the person wrote in the general after that message, since the last word is theirs. To read the goal first costs the person nothing: the turn that the answer opens is refused, and the message that asked for that look is given again. A Stop of the general, or a pause of theirs later than the message, cancels it, and so does a Stop of theirs on the other conversation after the message, though they lift it themselves; the message counts from when the door took it (`SurfaceEnvelope.taken_at`), also if the general was down. `if_revision` does not hold back that resume. An earlier release of the core does not know `Original.again` and would give the whole message as new: go back only with none waiting or in a turn: `rollback-check` names it. The request then says who asked and through where (`Consultation.person_asked`; `person_asked` in the ledger's author), and the topic shows it ("#Alpha resumed the goal of this conversation, asked by Ada, through Telegram (revision N). ..."). Not on a heartbeat, a voice dialogue's batch, a workflow's result or what comes back of an earlier request, not from another topic, not for another person, and never where the person stopped the conversation. Set, complete and pause stay refused there too. An entry of an earlier release ignores the mark and declines as before. A pause the session made of its own goal, or that another topic made, does not hold it. The loop brake is not lifted. A conversation of the old engine, or an entry before 1.21, gets the same change in words, as an ordinary request its own session decides. A Stop of whoever asked withdraws what was not taken yet. Tests `crates/daimon-core/tests/topic_goal.rs`; journey `tests/core_journeys/j_topic_goal.py` |
| Another conversation's goal, read first (contract 1.26) | `goal_get` with `conversation` returns, as a message, how that goal stands and at which revision, and shows nothing there; the other goal tools take `if_revision` and change nothing when the goal moved on. The same rule of who may. What the heartbeat's messaging lane brings (author `module:heartbeat messages`) is what others wrote, and so may be what a voice dialogue, a workflow's result or an inbox brings (author `module:return, on somebody else's words`): until the paired human writes again, the conversation changes nobody's goal on it |
| Reading a topic's earlier history (`topic_history`) | The `history` tool, on every harness: the conversation's own record in the core's store, its earlier sessions included ([core-spec](core-spec.md), *A conversation's own record*). Reading another of the daimon's conversations is not in it: `consult` asks that one |
| The operator's pause of a goal (the old engine's `goal maintenance`) | `daimon-entry goal-pause ENTRY.json --id ID --reason TEXT --for SECONDS` (1 to 3600), or `POST /v1/goal-pause` with the entry's `control_secret`. In one commit the active goal is paused and the journal keeps the id, the reason, the time and the goal's revision (mark `goal-pauses`, 64 kept). A running turn finishes. The goal goes on by itself at the deadline, also after a restart, or with `--restore`; the Topic is told both ways. A goal that anybody changed meanwhile is left as it is (`superseded`). The same id changes nothing again, another content under it is refused, and one pause is open at a time. `--id ID` alone reads it. `rollback-check` names a pause that is not over, because an earlier release would not end it |
| An arbiter | `arbiter: {"daily_requests_per_caller"?, "weekly_requests_per_caller"?}` makes the conversation one: it answers each request once, asks nobody and has no goal. What each conversation asked is counted per UTC day and week (from Monday) from the originals it keeps, and `/status` tells it. A request over the quota is declined at once with no turn, the topic shows it, and whoever asked reads when the quota opens |
| Agreements of the project | The adapter option `--option work-record=FILE` names the owner's file `{"root", "command", "timeout_seconds"?}` of the project's work record (daimon-matrix `specs/work-record.md`; the `record/` at or above the session's folder comes first). A turn that serves another conversation's request shows its open agreements as data, and the tool `record_add` records a new one in one call. One that cannot be read shows nothing. The adapter's environment is empty: a command that needs `HOME` gets it with `env HOME=...` |
| The human's `/renew` | The same renewal, asked by the human from Telegram (`/renew`, `/renew REASON`), as a journaled control `{"op": "renew", "reason"?}` or typed in the app: Only the paired human's own command counts (the Telegram sender, or the `author` the app item names, must be the configured `human`); anyone else, or a sender that cannot be verified, is told so where they wrote and nothing changes. `Core::renew_or_tell` renews with the core's continuity seed and the human's reason ("the human asked for it" without one), only at rest, recorded as by that human. While a turn runs, a stop still settles or no session is bound yet, nothing changes. Either way exactly one reply goes where the command came from (its Telegram topic, or the app conversation and input), also for the first command of a conversation, never to the conversation's home. What the previous session refused before work and waits for its next try is offered to the new session at once (a quota refusal waits on: it is the same harness), as by the operator's renewal; the notice of a message kept because the harness is unavailable names `/renew`. `/renew later` is answered as not available: postponing belongs to the automatic renewal policy (#1822), which this entry does not have. Journey `tests/core_journeys/j_human_renew.py` |

What it deliberately does not have: R2 HTTP routes (the flag drives
its import steps), a way back, direct Telegram polling, a web ingress, drafts (the
text of a running turn), and the reading of video, stickers and files that
are neither a picture nor sound.

## Handover (R2 in, one way)

The incoming steps the test entry exposes as `/v1/handover/...` for a
driver, the production entry takes by itself from the flag, each recorded
before the next, so a restart continues from the recorded step
(docs/runbooks/core-move-conversation.md).

**Held start (R2 into this core).** With the flag naming `old` the owner and
a handover to `new` open, the entry starts held: it serves nothing (no
journal, Telegram, door, ledger or status port; no ready file) and waits for
the driver's steps on the old engine. From `positioned` it translates the
old engine's M1 bundle (`handover.bundle` in the configuration) with
`daimon-continuity-bridge` as the test entry's driver does: the bundle must
be the one whose digest the flag recorded at `exported`, and intact. The
translation names the entry's conversation, harness and identity, is kept as
`DIR/handover/ID.core.json`, and its carried files go to the file store.
Then: import held (dormant), `imported`; verify against the bundle,
`verified clean` (or `discrepancies`, which aborts); `flip`; `release`;
activate the copy and serve, taking the journal from the recorded position.
The import replaces the copy and the verify only reads, so a crash at any
point resumes; a handover aborted before the flip (stop, lease, `recover`,
`abort`, a refused import or a verify not clean) leaves the conversation on
the old engine and the entry ends (exit 0) without serving. After the flip
the old engine is refused as a writer by the flag: its entry points journal
for the new owner and it takes nothing.

What carries over: the conversation's originals with their outcomes,
history, goal, consultations, stop and workspace path. The old native
session is carried archived, read-only: a native session of another engine
(and, for the Integradora, another harness) is not resumed here (C3). Its
harness and its id are those of the export's effective session
(`contract.native.effective`), never the harness of the last turn with an id of
another place; where the export gives none, none is carried or named. The new
native session starts from the bridge's continuity seed, built from the
conversation's history (its latest turns), given once. With `handover.seed_file` (a
seed file the operator prepared, read as `/v1/renew-file` reads one:
owner-only, UTF-8, at most 4 MiB) that text goes first in that seed, before
the bridge's latest turns, so the first turn of the moved conversation, also
one the import carried queued, starts from it. `conversation.seed_file` is
not used for a moved conversation: the import binds its session.

Only a conversation with nothing pending in the old store moves
(SabioFable's ruling on #1883: the engine that started the work finishes
it). Pending is the old store's own: kept unsent, queued, held by a stop, or
a turn still running; uncertain and interrupted are history. The held start
refuses a bundle with anything pending and names each row
(`daimon-continuity-bridge pending BUNDLE.json.gz` lists them). Since the old
engine may no longer be able to finish them, the closing act closes
the original instructions among them (kept unsent or queued, never
exposed) before the base export, with no working old engine:
`scripts/continuity_close.py close STORE PENDING.json RECORD.json
FLAG_STORE [--dry-run]`. It writes the old engine's own terminal form for
them, the owner's retirement (`cancelled` with an `owner_retirement`
receipt: reason "closed by the move, not processed", kind `closed_by_move`,
the act's id, the previous phase), which every delivery, recovery and
late-packet path of the old Gateway leaves alone and its deserializer reads
(test `the_moves_closing_act_leaves_a_row_this_engine_reads_and_never_runs`
in `src/store/original_delivery.rs`). Inside its transaction every row must
still have the exported state, session, chat and thread and document
(SHA-256), with no exposure evidence, no running turn and no session request
still requested; else nothing is closed. An original the old engine packed
into a late packet (whose row lists it) is closed only together with that packet's instruction,
of the same session, in the same act (the packet was never sent, so neither
was the original; the old engine's own `retire-unsent` refuses such an
original alone). Anything else pending (another
table, a turn still queued, running or observing) is refused by name. Each
act has an id and a 0600 record with every row's previous phase and
document; `reopen STORE RECORD.json FLAG_STORE` restores exactly the rows
that still carry that act's id and the document it wrote; a late packet
and its originals are one linked set, checked whole before any row is
written and reopened whole or left whole with the reason. Lock order, in
both: the flag store's write lock first, held from reading the owner until
the old store commits, then the old store's; `close` needs the old engine
owning the conversation and a handover at `at_rest` or `writer_yielded`,
`reopen` the old engine owning it and no handover in progress. A closed row
moves as history (interrupted) and never runs.

What the import maps, and what proves it (SabioAstra on #1883). An original
is answered only with a proof of its answer in the export; without the proof
it is uncertain (visible, never replayed) or still open, never silently
closed. An original the old engine packed into a late packet stays kept
unsent there for good: it has the outcome of its packet, by the recorded link
between both (answered with the packet's answer; uncertain, refused or cut as
the packet was), and is pending only while the packet is. An unknown state stops the move. An instruction accepted in the old
store with no proof of its answer is never offered by the new core. The rows marked
pending below make the held start refuse (above); the translation itself
still represents them, for the test engine's moves.

| Origin | Old state | New state | Proof | Without the proof |
|---|---|---|---|---|
| Telegram update | `settled` | answered | its turn is in the export and completed | uncertain |
| Telegram update | `handled` | answered | the source row the old engine writes with the instruction (same transaction) | uncertain |
| Telegram update | `journaled` | not imported | the journal delivers it | |
| Telegram update | `stop_held` | pending (queued under the stop; interrupted when no stop holds) | | |
| Telegram update | `received`, `queued` | pending (queued) | | |
| Telegram update | `processing`, `answering`, `started`, `steering`, `undetermined` | uncertain | | |
| Telegram update | a command, a bot's message | not imported | | |
| App input | `claude_replied`, `matrix_replied`, `answered` | answered | the state is the reply's | |
| App input | `accepted`, `foreground`, `settled` | answered | its turn (`local_turn`) completed | uncertain |
| App input | `routed` | answered | its `conversation` source row | uncertain |
| App input | `journaled` | not imported | the journal delivers it | |
| App input | `received`, `queued`, `pending`, `retained` | pending (queued) | | |
| App input | `retained_unsent` | pending (kept unsent) | | |
| App input | `claude_rejected`, `interruption` | interrupted | | |
| App input | `uncertain`, `preparation_unconfirmed`, `foreground_captured`, `matrix_received`, `matrix_requested`, `claude_unconfirmed`, `sending`, `steering`, `general_delivery` | uncertain | | |
| Instruction | `accepted` | answered | its turn (`local_turn`) completed | uncertain |
| Instruction | `cancelled` with `new_core_journal` | not imported | the journal delivers it once, under `instruction:ID` | |
| Instruction | `cancelled`, `rejected` | interrupted | | |
| Instruction | `submitting`, `steering`, `uncertain` | uncertain | | |
| Instruction | `queued` | pending (queued) | | |
| Instruction | `retained_unsent` | pending (kept unsent) | | |
| General delivery | `delivered` | answered | its turn completed | uncertain |
| General delivery | `received`, `queued`, `pending`, `retained` | pending (queued) | | |
| General delivery | `retained_unsent` | pending (kept unsent) | | |
| General delivery | `uncertain`, `sending`, `submitting` | uncertain | | |
| Engine-flag return | `retained`, `handing`, `queued` | pending (queued) | | |
| Engine-flag return | `submitting`, `uncertain`, `submitted` | uncertain | | |
| Engine-flag return | `routed` | answered | the route's authorship row names it | uncertain |
| Engine-flag return | `refused` | pending (kept unsent) | | |
| Instruction | `cancelled` with the closing act's `owner_retirement` (kind `closed_by_move`) | interrupted: closed by the move, not processed | | |
| Turn | `queued`, `running`, `observing` | pending, with that state (the closing act does not close it) | | |

Authorship: one label per original, written once by the bridge's
inventory (`daimon_continuity_bridge::inventory`) and read by the
translation, the continuity seed, the census and the closing notice alike.
The labels: the paired human with a proof; another person with a proof; a
session or module when the record says so; author unknown. The proofs: a
Telegram message's `from`; an app input's recorded human; an instruction's
source row of a person's channel (Telegram, the app), the document's human
agreeing when it names one. A session request, a session author record or a
local producer's channel is "session or module"; such a record beside a
person's channel is a contradiction. A contradiction, or a missing source
row, is "author unknown": never chosen between, never shown as `human` (also
not in the seed), with no human's authority. A turn of the seed no original
is bound to is "author unknown" too. Evidence is reconciled before anything is
labelled: every record of the same words (the Telegram update, the app input,
and each instruction whose source is that update or input) must agree, or
each of them is "author unknown"; a turn takes the label its bound originals
share, and is "author unknown" when they differ. Seed, notice and translation
read these reconciled labels. An instruction is answered where a
person wrote only when its source row is of this conversation's own chat and
thread and of the same origin (a Telegram message, or the app conversation
and input); otherwise internally.

The closing notice (`handover.closing_notice: true`): when the move ends the
human gets one message, in Spanish, generated from the same inventory
(`daimon_continuity_bridge::closing_message`), imported with the
conversation as a notice and published by this core in the conversation's
Telegram thread; its published receipt (`/v1/observe`, delivery
`d-move-closing-ID`) closes the move. Over 4,096 characters it goes in parts,
in order, the next ones under `d-move-closing-ID-p000002` and on. Each starts
with its number ("2/3") and has its own receipt; a restart sends only the
missing ones. The move is closed when every one of its `parts` is published,
or settled as arrived by the operator ("Telegram writes"), not before. A person's Telegram message the
closing act closed goes first, with its words, as old and not run; then each
request of a person (or of an unknown author) that did not end with an
answer: its date in Córdoba time, who by its label, one line of what it was,
and "no sé si se hizo" or "se cortó" (consecutive ones of the same day,
author and state with no words of their own share one line with a count:
"2 audios"); sessions' and modules' requests as a count, with the list
offered ("Si querés, te paso la lista") and never named by a path, since
the person is on another host. The list is kept in
`handover/ID.closed-from-sessions.txt` (0600) and the moved session's seed
names it, so the conversation can give it when asked. Every session's or
module's request is counted; the one that carries the message told first
(the late packet the old engine packed it into) is marked "lleva el mensaje
de arriba", only by the recorded link (the packet's row lists the original,
of the same session, and the original's `late_context` names the packet):
with no recorded link nothing is marked, whatever the words. Answered ones are counted as "cerrados", never "entregados";
nothing is redone on its own.
`cargo run -p daimon-continuity-bridge --example census -- BUNDLE.json.gz`
prints how many of each row an export holds, read only.

No conversation with a goal moves; its goal is cleared first (Nicolás,
2026-12-22: "No mudemos sesiones con objetivos"). The held start refuses to import a bundle
whose contract does not list its goals, lists a Gateway goal, a native goal
the adapter read with a status other than none or cleared (Claude's transcript
keeps the record of a goal `/goal clear` ended; a cleared goal of another
session does not count), or a native goal that could not be read; whose `gateway_goals` table holds a row; or whose effective
native session has no native read that says none or cleared. "Could not read" is its own
state and refuses; it is never written as "no goal". The imported bundle is
checked again (a kept translation too). The handover stays begun: the
operator checks the flag first (`daimon-engine-flag STORE handover KEY`) and, if
the handover is still in progress, aborts it (`daimon-engine-flag STORE abort ID
REASON`); the goal is cleared on the old
engine (its text kept in the seed), read back with
`adapters/claude/goal-read.py`, exported again and the move starts again.

There is no way back from this entry: the migration is one-way
(Nicolás, 2026-12-13). After the flip, recovery is a forward fix on the new
core.

Tests: `src/handover.rs` (a held start, a wait for the outgoing steps, a
crash at each point of the import, an abort, a verify not clean) and
`tests/core_journeys/j_entry_handover.py` with the release build of the old
engine (the move with a crash mid-import, a rollback before the flip).

## Pictures and voice of a message (#1554)

Telegram's photos, picture documents, voice and audio are read before their
message is received; the conversation's later messages wait, in order, and a Stop
does not: it ends the commands at work, and a download that comes later is let go
and not kept (the file is then told as not read), and what is sent before Resume is read after it. What anyone
sends in this conversation's own chat and thread is fetched (Nicolás, 2026-12-19;
the old engine fetched only its human's). The members
of an album arrive as one message each, with its picture and caption (the old
engine journals them as controls). The relay's `downloadFile` takes a file id
and gives the bytes back, so neither the token nor Telegram's path leaves it, and
only for the file of a message (of anyone) that waits in this
conversation's journal (`--journal`, the flag store), and only to who brings the
secret both read from one file of mode 0600 (`relay_secret` in the entry's
configuration, `--secret-file` of the relay): another program of the host gets
nothing, and what is refused is not looked up at Telegram. Without one of the
three no file is given. A file is kept once in `DIR/attachments` (0700, files
0600, named by SHA-256) and goes with its message as an attachment **when the
harness declares its type**; a day after the last waiting message that carried it,
it is removed (looked at every hour); one that the receipt of a message names stays
until the core has that message. A file is at most 20 MiB (Telegram's limit for bots); a turn takes at
most 8 files and 4 MiB together, or one larger file. What a harness gets:

| Harness | Declares | A picture | Any other declared file |
|---|---|---|---|
| Claude, `sdk` and `agent-sdk` | `image/*`, `audio/*` | Image block of the user message (PNG, JPEG, GIF, WebP, up to 4 MiB a message), and its path | Its path |
| Codex | `image/*` | `localImage` of `turn/start` and `turn/steer` (the same four types), and its path | Its path |
| Antigravity, Muse | PNG, JPEG | In the prompt, up to 4 MiB | None is declared |

The path is in `DIR/attachments`, in the text of the message, as in the old engine;
there a picture has a copy with its ending, by which Claude's tools know it, made
anew from the checked file for each message.
With Claude and Codex such a message is also steered into a running turn, with
its picture. With the others it waits for the next turn: with Antigravity a
message of text too (ADR 0009, point 5), but that turn comes at once where the
harness can stop at rest (see "A message during a turn" below).

Only a voice message is written down, as in the old engine and by the same command.
`audio` messages and sound sent as documents are files like another, whatever
their length: the command may be paid by use. `voice` in
the entry's configuration takes two values of `[voice]` in the old engine's (or of
the profile it selects there by default):

```json
"voice": {"transcription_command": ["/path/to/the/command", "ITS", "ARGUMENTS"], "timeout_seconds": 60}
```

`ffmpeg` decodes the clip first (found in the entry's `PATH`); silence and clips
over two minutes are not sent. The command gets the file's path last and answers
`{"text": ...}`. Both commands end with the entry, however it ends, with all they
started in their process group. It runs once: a failure, an entry that stopped meanwhile, or a
receipt (`DIR/media`) that cannot be read, is told and not asked again. Only a command that
could not begin, and called no provider for sure, is
[tried again by itself](interaction-voice.md#a-command-that-cannot-begin). The person sees "Automatic voice transcript", the
conversation gets the words (`voice_transcript`), and the sound itself too only
where the harness declares it, which is Claude. A clip over two minutes goes to
Claude as a file (#1538); elsewhere it is told as not read. Without `voice` every
shorter clip is. Unlike in the old engine, a caption may come with a clip.

What is not read is told with its reason, and the caption still arrives.
Photos sent as an album are separate messages. Journey
`tests/core_journeys/j_files_in.py`.

## A message during a turn (contract 1.11)

Antigravity and Goose over ACP take no message into a running turn, and a turn
can run for many minutes (a `cargo test`). So the core emulates the steer, for
every topic of every daimon whose adapter declares `interrupt_at_rest` and not
`steer`:

- A person's own message that arrives while a turn runs (received after it
  started) asks that turn, once, to end at rest (`interrupt_at_rest`, event
  `rest_requested`, the turn's `rest_requested` in `/v1/observe`). Nothing
  stops then: the turn goes on, shows its drafts and messages, and is bounded
  by its deadline as before, with no grace that ends the worker.
- The core asks only a turn whose originals are all a person's own messages
  of that conversation, and only once the harness accepted its prompt. A turn
  that answers a consultation or another conversation's request, integrates a
  consultation's return or handles a module's event is never ended for a
  correction: what it owes elsewhere is not given up; it ends by itself and
  the message runs after it (#1791 review r2). A correction that arrives
  before the prompt was accepted asks once it is.
- The adapter stops it only once the harness took the prompt and nothing it
  started still runs. The kit waits until the turn is accepted and no tool
  call the harness reported is open; the ACP adapter also until the agent
  sent something for the prompt, the prompt is not held behind a turn of the
  agent's own, no tool call the agent was allowed to run is still unreported,
  and no daemon (`IsDaemon`, also one started by a turn of the agent's own,
  known from the moment the agent was allowed to run it, with or without a
  prompt open, for the life of the process, #1791 review r5)
  or unfinished work of any prompt is in the background. Then it sends
  `session/cancel`. Where that moment does not come, the turn ends by
  itself, and the message runs after it, as before.
- The next turn runs at once with the message(s), each led by
  `contract::DURING_TURN`: "Este mensaje llegó durante un turno activo; el
  trabajo en curso no se interrumpió. Evaluálo y seguí según tus instrucciones
  previas y lo que te dice el mensaje." It is framed only where the turn ended
  with nothing cut (completed, or stopped at rest); not after a Stop, a hold,
  the deadline, or a worker lost with the turn.
- The turn it ended is `interrupted`; what it published stays, and its
  messages are released as for a Stop, with no notice. The goal it served goes
  on after the message as after any turn; the core starts no resume beside it.
- A consultation's return, a request of another conversation and a module's
  event never ask: they wait for the end. A stopped or held conversation asks
  nothing; a Stop after the request stops the turn at once.

Why at rest: agy's own change log says that `session/cancel` stops the
prompt's running tool calls and its subagents and background tasks ("such as
dev servers"), and a spike on Antigravity's SDK runtime saw a cancel kill the
running command. The fake agents of the suite do the same
(`tests/native_fixtures`), and the conformance case
`steer_emulated_by_a_stop_at_rest` proves on them that a tool running when the
message arrives is not cut. Limit: a command agy sent to the background whose
tool call it reports as completed, or a background subagent it does not report
as a tool call, is not seen by the adapter, and a cancel at rest would end it.

The ACP adapter also adds to the standing identity of Antigravity and Goose:
"Before you start a long process or tool, first write a short message the
person can read while you work: what you understood and what you will do." A
tool call closes the message written before it, which goes out at once as a
message of the turn (contract 1.7) and reaches Telegram as a progress message.
Journey `tests/core_journeys/j_emulated_steer.py`.

## One writer

The entry takes an exclusive lock for its conversation key (a file beside the
flag store's canonical path, `<store>.writer-<key>.lock`, so a symlink or another spelling of the same store takes the same lock) before it opens anything: a second
entry for the same key refuses to start, whatever its directory. It refuses
to start unless the flag names `new` the owner of its key, or a handover is
moving the key to `new` (a held start, below). It reserves, confirms and releases journal items and direct admissions
of its own key only (`claim_conversation`, `unapplied_conversation`,
`release_conversation_admissions`): another conversation the new engine owns
belongs to its own entry. The old engine never serves the key once the
record exists (its entry points journal instead of accepting). The record is
written right after the topic is created and before any human message
(runbook); `assign` refuses a key with anything journaled.

## Ingress (`src/ingress.rs`)

| Journal item (from the old engine) | Becomes |
|---|---|
| Telegram update in the home thread | Human original `tg:UPDATE`, author the Telegram user, answered in the thread replying to the message; a picture or sound comes with its message or is told as not read (below, #1554) |
| Exactly `/stop` (or `/interrupt`), `/resume`, as the old engine recognized them (`x_control` in the journaled update: its `normalize_command` result, case and spaces normalized, or `stop_phrase` for a stop typed inside a message) | The conversation's stop (ledger withdrawals first, review r11) or resume, applied once by the journal key. A Stop pauses an active goal and records that revision on the stop; `/resume` lifts the Stop and resumes that goal too (unless it changed since, or the human paused it again during the Stop: that pause detaches it), recorded as the human who resumed, and says so. It always gets one answer at the command's place: resumed, nothing was stopped, kept until a new worker confirms the Stop, or refused while what was stopped may still run (`Core::resume_or_tell`). The core tells a Stop at the conversation's home; one asked elsewhere (the app) is answered there: "Stopped", in the core's words, only once it is confirmed, which is waited for up to a second, else "Stopping"; a new `/stop` of a stopped conversation is answered "Already stopped" on either. Because it may resume the goal, `/resume` needs the paired human's evidence like `/goal`: the Telegram sender (`from`), or the `author` the app names (typed `/resume` or the control `{"op": "resume", "author"}` the Gateway journals for the app's button); anyone else, or no sender, is told so where they asked and the Stop and the goal stay as they are. No other entry point resumes a conversation (refused). A goal paused apart from the Stop (`/goal pause`, the session, a pause before the Stop) stays paused, and the answer says so and names `/goal resume`. The two controls stay distinct |
| `/goal [ARGS]` from Telegram (`x_control` `{command: "/goal", args}`, no old-engine change), typed in the app (`/goal ...`, the name in any case), or the app's control `{"op": "goal", "args", "author", "client_id", "return"?}` | The person's goal command, read as the old engine reads it (`src/app/goals.rs`, `session_goal.rs`): arguments trimmed, keywords in any case. none: shows objective, status, revision, who paused it and what waits; `pause`; `resume`; `clear` (also `stop`, `off`, `reset`, `none`, `cancel`); `edit OBJECTIVE` or any other text: sets the objective (at most 4,000 characters) and starts it. Differences from the old engine: no reply editor for a bare `edit` (told, nothing changes), no confirmation button before replacing a goal, no text-file objectives, and the accounting is kept across a replacement (the core's goal keeps it). Only the paired human changes the goal: the Telegram sender or the app item's `author` must be the configured `human` (never a default when the door carried none); anyone else is told so where they asked and nothing changes; anyone may see it. Recorded as that human. `Core::human_goal` applies it and the answer, in the same write, once per journal key (also when re-applied after a crash), goes where it was asked with the real result: set or resumed at revision N and whether it goes on now, when the running turn ends, or after `/resume` because the conversation itself is stopped; nothing was paused; no goal. A resumed or newly set goal really goes on on every harness, by the one rule below. The objective is kept exactly as written (only the keywords are folded). Typed in DaimonApp with a Topic selected (or as `#Topic /goal ...`) the Gateway queues it for that Topic as the command it recognized (below): `command` in `src/ingress.rs` is the one path of every command, from Telegram and from the app. A command the entry does not offer is answered as unavailable in the app too. An objective longer than a message is answered in several, whole. Tests `crates/daimon-core/tests/human_goal.rs`, `ingress` unit tests |
| A command typed in DaimonApp for a Topic: with it selected, or as `#Topic /command` | `#Topic` is read with the names the Topics have now (`routing::profile`); a name or a selection that names nothing, two Topics, someone else's or a different one than the other indication names is refused in the app with the reason: no conversation changes and no model reads it. So is anything sent from a page that shows another entry generation, checked before it is journaled. An id sent again stays where it went first, once. A command waits in the flag store's `commands`, in the journal's order but apart from it, because an earlier entry would read it there, answer it on Telegram and confirm it: it is queued only for an entry that said at start that it takes commands (`FlagStore::register_entry`; an earlier entry's start ends that), and is otherwise refused in the app. One not started when an earlier entry takes over, when the conversation changes owner (also if it comes back; an aborted handover changes none), or after five minutes, also reserved behind another item, is closed for every entry in one transaction and the Gateway answers it in the app: not applied, or, when an entry had started it and did not confirm it, that its result is not confirmed yet and follows if it arrives (nothing, when its answer was already handed over). Compaction removes a finished command's payload, never its id and how it ended, so an id sent again is never a new command. The Gateway reads the name of any command once, in any spelling (`normalize_command`), before it decides what it is, so `/RESUME` is the Resume. Every command ends with one answer where it was asked: one the core refuses for good says why. `/stop` and `/resume` stay in the journal, which every entry reads; the general's own `/goal`, `/renew` and `/resume` travel as its text, as before, and its `/status`, `/pending`, `/model`, `/effort`, `/rename` and `/new` are queued. `crates/daimon-engine-flag/src/commands.rs` |
| `/status`, from the same places | The conversation's state, answered once where it was asked: harness, model, effort, seat of the account pool, how much is left of the account's limits and when each starts again, whether it works (and for how long), is stopped, held or at rest, messages waiting, goal, session. It changes nothing and needs no sender. The model and the seat are what the adapter reported since it was last started (`model.json`, `seat.json` in its state, the slot alone, never the account); before its first turn, the configured model. The goal is shown up to 800 UTF-16 units, marked where it was cut (`/goal` shows it whole), so the answer fits a Telegram message. The limits are what the provider last told the harness (`usage.json`; on a seat of a pool, what any session on it was told), with the age of a reading older than five minutes; a limit whose use was not told says so; a harness that tells none (Antigravity, Muse) is said to have told none. The context used is what the harness counted at its latest answer (`context.json`, Claude; the others are said to have told none), and the models and the harness's own commands are those it offered as it started; its commands are listed, not run from here. An app answer is shown in the app's conversation (`#Topic: ...`); with `app_stream` set, also in the Topic's own view. `src/status.rs` |
| `/pending`, from the same places | Only the paired human: what waits for them in this conversation, read from the core's records and answered once where it was asked. Waiting, and counted: each commission the daimon opened for the person, `NUMBER. what: why`; a Stop, and the loop brake. In the general conversation (`role` `general`) also each other one of this host that is held and that only a person lets go on (a Stop, or the brake of a goal whose turns are cut), since when, what lifts it and how many requests wait there; one that something else may lift too is listed apart, and so is one of which it is not known now (`src/holds.rs`, #1998). Apart and not counted, here nor on `/status`, with nothing asked of the person: each other commission of the conversation that is `blocked` (`Core::blocked_commissions`, `Blocked::for_person`), which waits for another conversation or for work that runs; it has its number, its button (`↔`) and the same ways out. Where such a one does need the person, its daimon opens that for them too, and `report` tells it so. Apart, what is not confirmed: their messages of the present session with no certain outcome (`Core::unsettled_messages`) and the deliveries that may not have arrived (`Core::uncertain_deliveries`). Each line says the way out. A text is repeated only where everyone saw it: from elsewhere, only that there is one. The newest five of each; of what is older, the number and the name of each one that can be taken off, and of the rest how many. `/pending NUMBER` shows one whole. `/pending done NUMBER` takes it off alone: closed as done (`Core::take_off`). `/pending cancel NUMBER` closes it as declined (`Core::cancel_item`): what was asked of another conversation is withdrawn, and work that already runs is not stopped. Neither runs a turn; both hold also under a Stop, and the daimon is told in its next turn, one apart from the other. `/pending answer NUMBER TEXT` gives the daimon that text as a message of the person's that quotes what it answers, and closes in the same write what the daimon opened for them (`Core::answer_item`); work of others stays until its daimon closes it. `/pending history` lists what does not wait any more, 20 a page, newest first, with who ended it and how (`Core::settled_items`); it is only read. The number is the one in the commission's id: it does not move when others come or go, and while two that wait have the same digits both show the whole id. What is asked of one that does not wait any more changes nothing, and the answer says how it ended. **In Telegram** the same is done with buttons: the list has one for each (20 a page) and one for the history; one shown whole, and the notice that says once that it waits, have Answer, Done and Cancel. A button carries the command it stands for (`callback_data`), so a press takes this same path, by who pressed it, once: the Gateway journals it, also while the entry is down, and only acknowledges it. The buttons are made when the message is sent, from its first line and what waits then. Answer asks for the text. A reply to that question, to the one shown whole or to that first notice answers the one its message names, at any time, and never another. The person's next text there answers too, within an hour, and only if the question was in the chat when they wrote it: it was published, and the text's message number is greater than its own. Any other message of theirs, another one opened, or a Stop ends that wait, and their text is then a message as any other. Commands, files and voice do not answer. Telegram may tell of a press on an old message without its Topic: the button carries it too (` @THREAD`), and the Gateway places the press by it. A reply to one already settled is a message as any other, and they are told. Buttons of the old engine still in the chat open the new list, or say that they are of the old one. **What the old engine had and this has not**: (1) its harness's native questions, for the core records none, and the list says so; (2) the history of what was settled there before the Topic moved; (3) the link buttons of a task, whose links are here in its text or nowhere; (4) the activity card's line with that count and its button, and the silent card with them alone that came by itself while something waited: here what waits is shown once, with its own buttons, when it begins to wait, and its count is on `/status`; (5) one language: the old engine wrote in Spanish or in English, by its host's setting (`telegram.human_request_language`, not by person), and this entry, which has no such setting nor knows the person's language, writes the new texts in both and the older lines of the list in English. `/status` begins, for the paired human alone, with how many items wait for them in this Topic, if any does, and in Telegram has a button that opens the list; a Stop or the loop brake, which the list counts too, is in its state. `/questions`, there the same command, is answered as unavailable. `src/pending.rs` |
| `/model [NAME]`, `/effort [LEVEL]` (or `/think`), from the same places | Without a value, what it is now, to anyone. With one, only for the paired human: the adapter checks it together with the configured options (`--check-config`), one it does not take is refused with its reason, and so is a model that is not in the list the running harness gave at its start (Claude in its `initialize`, Codex in `model/list`, Antigravity in the session's options; the adapter writes it to `models.json`), so a new model needs no release of ours. Before any list, or with a harness that gives none, the answer says that nobody checked the name. The check runs apart: a Stop behind it goes first, and then the choice is not made. The rest is kept in `settings.json` in the entry's directory, for the harness the conversation is on. `default` takes the configured one back, `reset all` both. They are adapter options, so a new worker takes them: the present one is replaced before the next turn (`Core::restart_at_rest`), on the same native session. A running turn is never cut, nor is a task the harness runs in the background or whose end it has not told the model yet, nor what only its adapter knows of: it is ended only on its adapter's word (`rest`) that nothing runs. Until then turns run on the present worker, messages do not wait, and the answer, or one notice after it, says what it waits for. `/status` shows the choice, and what the last turn ran with where it differs. `src/commands.rs`, `src/settings.rs`, `crates/daimon-core/src/engine/restart.rs` |
| `/rename NAME`, from the same places | Only the paired human. The Telegram writer renames the Topic with `editForumTopic`, which the relay takes for this Topic alone, and the person is told how it went where they asked. One at a time; one posted without an answer is told as uncertain and never posted again. The name goes to the flag store (`FlagStore::rename_conversation`): the other conversations find it by that name, and the Gateway takes it for the app's list and for `#Topic` |
| `/icon EMOJI`, `/icon default`, from the same places | Only the paired human. The writer changes the Topic's icon with `editForumTopic`, once and with the same rules as a rename (one change at a time; one that may have arrived is told so and not sent again), and answers where it was asked. The emoji is one of those Telegram gives Topics (`getForumTopicIconStickers`, read when it is asked); `/icon` alone, or with another emoji, answers which there are. There is no picker with buttons |
| The Topic's name or icon changed in Telegram's own interface (`forum_topic_edited`) | Taken from the paired human alone, with no answer: `/status` has both, and the other entries and the app get the name. An icon that is not one of Telegram's for Topics is shown as "a custom emoji". What the bot changed itself comes back this way too and is not taken, nor another person's change |
| `/topic [NAME]` (also `/new-topic`, `/new_topic`; "New topic" without a name), from the same places | Only the paired human. One topic is created, as by the daimon's `create_topic`, and that is said at once; a name of more than 128 characters or of several lines, or a stopped conversation, creates none and says why |
| `/new [NAME]` (also `/clear`; text after it is ignored, as in the old engine), from the same places | Only the paired human. The renewal of `/renew`, with its answers, and then the rename when a name is given |
| `/status`, `/model`, `/effort`, `/think`, `/rename`, `/new`, `/clear` (as `/new` with no name) typed in DaimonApp for a Topic of the old engine | Not the entry's: the Gateway runs its own Telegram handler, once per message id, and shows what that answers in the app instead of posting it. Any other command there is refused in the app, but for `/goal` of a Claude Topic. `telegram_ingress.rs`, `run_app_command` |
| Any other command or subcommand (`/fork`, `/stop status`, `/stop release`), a control the old engine did not name, a web control | A notice at the home, once: "... is not available in this conversation yet ... keeps serving". No state change |
| A Telegram update without `x_control` (a caption "/resume", any command-looking text) | An ordinary message. State changes only on an operation the old engine recognized; there is no fallback parse (switch-on requires a Gateway with this PR) |
| The person's message routed to the Topic from DaimonApp (`return.surface: "web"`, #1785) | A human original, answered in the app's conversation. Its files come with it, as with a message to the general: the pictures first, in the order they were chosen, then the others. The text says the point the person marked on each picture, and names a file that could not be read |
| Instruction routed by a human from another Telegram topic | Cancelled by the old engine before it is journaled (`routing::dispatch`), in both modes; the entry refuses one that still arrives. The new engine has no path to answer at that origin, and answering anywhere else is the wrong destination |
| Session request of an old-engine conversation (`obligation`, `from`) | With a door (below) it does not come through the journal. Without one, coordination off: refused by the old engine before admission (the tool's answer says so); one that still arrives is refused and logged. On: an original attributed to that conversation, answered internally |

## Cross-engine coordination is a switch

`cross_engine` in the entry's configuration and in the Gateway's
`[engine_flag]` section, **off by default** (the isolated start). Off:

- the old engine refuses a `session_request` to a topic another engine owns
  and that has no local door before admitting it, with the reason in the tool's answer; and cancels a
  routed instruction to such a topic before it is journaled;
- a consultation that still reaches the old engine is answered with a
  refusal event, never handed to a turn (checked before the ownership check
  and the direct admission; the retained row goes `retained` → `answered`
  in one write), also while a Stop holds the topic's other returns (#1580).
  It holds none of the conversation's later returns.

On, #Rewrite takes the requests that arrive in the journal. In both modes the
core refuses #Rewrite's own `consult` before it opens (the harness sees the
refusal): what it needs to ask another conversation is #1728. SabioAstra's item 5 of the #1582
review must be done before it is switched on in production:

- **done:** the durable obligation → instruction → turn link in the old
  engine (below, "the turn that serves a consultation");
- **open:** the ledger's per-event decision (`admit_effect`) for Stop and
  redelivery in the entry, after #1580 (which corrects that decision) is on
  master, in its own PR.

## Everything paused for a time (`global_stop`)

`global_stop`, in the Gateway's `[engine_flag]`, names the folder of the releases and lets the
person pause every conversation of this host with `/stop all` in Telegram (in the app, for a being
with no Telegram). It is off by default,
and stays off while a release that could serve, the way back too, does not read the pause
([session-stop.md](session-stop.md)).
The way back to an earlier release with a pause's work open is tried by
`tests/core_routes/pause_rollback.py`, with that release's own programs; that no Topic
crosses to one while a pause holds (*One pointer*), by `tests/core_routes/pause_crossing.py`, with its own
`start-topic` too.

## The old engine off (`old_engine_off`)

`old_engine_off = true` in the Gateway's `[engine_flag]` (read at its start;
absent or `false`, nothing changes) switches the old engine off while its
process stays as the door of Telegram and the app, the heartbeat's producer
and the app's host. It then starts no native turn, for any conversation: no
worker is opened, no goal is started or continued, no context is summarised by
a model. A turn that already ran is still collected, never begun again.

What a person writes to a conversation the old engine owns goes to the flag's
journal, once and in order, and they are told where they wrote that it is
saved and that nothing works on it yet. An app message that starts with
`#Topic` goes to that Topic without the general: the Gateway routes it (also
with the setting off, once the new core has the general). In Telegram's
general it waits with the general; one of the new core hands it over word for
word. What waits is served, in order
and once:

- by the new core, after the conversation's handover, which gives it
  everything after the exported position. `assign` (a conversation opened with
  no history) is refused for a Topic with anything in the journal; or
- by the old engine, with the setting back to `false` and the Gateway started
  again. A message sent then waits behind them.

Sources the journal does not hold stay in their own store, known unsent, until
then: the returns, alerts and tribe requests of a general the old engine
owns, Gateway goals, workflow steps. An app command typed to such a
conversation is refused with that reason. `/stop` with nothing waiting is
answered at once; behind waiting messages it waits with them.

Its resident consoles and active native goals are closed apart, by unit and
session: `scripts/old_engine_close.py count PROFILE` only counts;
`close` refuses while the setting is off or a session is busy.

The drill, on a synthetic installation: `tests/core_journeys/j_shutdown.py`.

## The local door (#1694, `src/door.rs`)

With a door, a conversation of the old engine hands work to #Rewrite with its
ordinary `session_request` (same tool, same selector) and gets the result
back, with `cross_engine` off. The door is a Unix socket: `door` in the
entry's configuration, and the same path in the Gateway's `[engine_flag]`:
`doors = { "CHAT:THREAD" = "/path/door.sock" }` (or `new_topic_door`, for a
topic born on the new core). Nothing listens on the
network.

1. The old engine admits the request as any other, with the human original it
   stands on, and records it in the obligation ledger. It shows
   `→ Request to #...` in the sender's topic.
2. It reads the human original from its own store (the one at the start of the
   chain, when the sender is itself a helper; a request with none is not sent)
   and binds the request's content to its ledger record, once: text, human
   original and visibility (`bind_request`). Titles are not part of it. Then
   it sends one JSON line through the door.
3. The entry answers `{"accepted": ORIGINAL}` or `{"refused": REASON}`. The
   same instruction always gives the same original. Until it is accepted the
   old engine keeps the request and sends it again by itself, every 2 seconds
   and after a restart; the tool's answer says which of the two it is.
4. The original's author is the session (`Author::Session`: conversation,
   title, request, human original). The model reads it in the message's
   author; the human sees `← Request from #...` in #Rewrite's topic, once.
   With `report_to_topic: false` neither topic shows the request.
5. The request runs in a turn of its own, so its answer is nobody else's. The
   answer is a ledger event, kept until the old engine acknowledges it.
   It wakes the sender. A sender whose harness takes at most 8 KiB in one
   handoff gets the start, and reads the whole with `session_receive`, which shows only
   what the ledger admitted for that sender, never a suppressed or undecided
   result.

What the entry checks before it takes a request: the caller is this user
(the peer's uid; the socket is 0600 in a directory 0700); there is no author
field; the old engine owns the sender; and the
ledger has that same request for this conversation, with that same content,
not withdrawn and with no Stop of the sender settling. It takes the
conversation's direct admission first, as a returned result does: while an
earlier journal item (a Stop) or a handover is pending, the request is refused
and comes again. The
human original a request names, if any, is the old engine's record; none is
needed (Nicolás, 2026-12-19). The entry never takes a request as the human's:
it gives #Rewrite's turn no human authority, and its turn consults all the
same.

The Gateway also asks one question here, before it transcribes a clip again for
the person ([Transcribe again](interaction-v02.md#transcribe-again)):
`{"takes_work": "CHAT:THREAD"}` is answered with `{"takes_work": true}`, or `false`
while a Stop holds that conversation, an earlier journal item waits or a handover
is pending, or with `{"refused": REASON}`. It changes nothing. An entry of an earlier release refuses it, and then nothing is called.

It waits as any other input: for a Stop, for the loop brake (it does not lift
a pause, and counts as one step of a consultation chain), and behind the
human's messages.

Limits: a request the sender's Stop withdraws after the door took it still
runs in #Rewrite, and its result is suppressed; goals are refused through the
door; #Rewrite asks no other conversation yet (#1728). The
door goes away when both conversations live in the new core.

## The owner's standing identity (#1605)

`standing_identity` in the entry's configuration names the owner's identity file
(the one the old engine reads). Its text reaches the harness at the highest rank
the adapter has; without the option the harness is told its name only. The rules
are the old engine's: a regular file that only its owner can write, UTF-8 without
NUL, not blank, at most 16 KiB.

A revision that is not valid stops nothing. The entry keeps the last valid one in
`dir/standing-identity.last-valid` and serves it (or else the old engine's
`FILE.last-valid`). It reads the file every 10 s. `/status`, `GET /v1/health`
(`standing_identity`; `ok` stays true) and the alert `identity` say that it is
not valid and why. The conversation is sent nothing: the file is of every topic. Only where no revision was ever valid does
the entry refuse to start, with the reason.

A session takes a new revision when its next worker opens it, also a resumed one.
Codex keeps the developer instructions a thread began with, so the adapter gives
a resumed thread the text as a context of its turns, which Codex adds only when it
changed. The earlier text stays before the new one in the history of Codex and of
Antigravity (its system prompt gets the new text after the old). A harness that gets
its identity in the first prompt (Goose) takes it in its next
native session. With `alerts` configured (below), an invalid file is also an
`identity` episode of the entry's Alerts client, and a start refused for want of
any valid revision opens it before the refusal. Otherwise the incident is the
notice and the health field. `--identity-check` and `--identity-write` of the old
engine still validate the same file.

### The base context and identity first

Every harness gets one standing text, composed in the kit
(`adapters/kit/src/context.rs`), the identity always first:

1. the standing identity, then the being's own text (`OWN-TEXT.md` in the same
   folder: what it writes of itself, up to 80 KiB, and 96 KiB with all that the entry gives, as it is served, usually
   a link to the file it keeps; no setting names it, and one that is not valid
   is an `identity` incident, the being reads so in its context, and no turn is held;
   `/v1/health` says `own_text_bytes`, what is given of it; a copy of the standing
   identity in that file is not given again; the same file as `doctrine` is given once, and
   the Codex adapter leaves that section out where the `AGENTS.md` of the home it starts
   Codex with is the same text, which Codex gives by itself), then (only with one: a `body_orientation` or
   `doctrine` without `standing_identity` refuses the start, and never stands in
   for it) `body_orientation` (the being's orientation for
   this body, for CompAII its `EMBODIMENT.md`) and `doctrine` (an owner-held
   doctrine file), each validated as the identity is (16 KiB, last valid
   revision served, an invalid one at start refuses the start), then a role's
   duties;
2. `# This body`: the display name (`display_name`), the embodiment label
   `<being>.<harness>@<host>` (daimon-matrix `embodiment-labels.md`) from one
   source, the owner's labels registry (`labels_registry`,
   `dm.labels.registry/v1`, validated by daimon-matrix's rules as DMK's
   writers do): the being's name is the registry's for the `being_ref` of the
   harness's DMK binding (the `dmk_recall` custody of its MCP list), the host
   is its `body_ref`'s, the harness the session's, so a harness switch
   changes it. A being the registry does not name, a harness without a DMK
   binding, or a registry with embodiment overrides (keyed by embodiment ID,
   which a binding does not name) gives no label, which the entry says at
   start; a name is never invented. A being that chose how it is called
   (`display_names` of that registry) is shown by that name here and in the app,
   and its memory is signed with the registry's name as ever. An earlier release
   refuses a registry with that section, and its memory is not written then: put it
   only where no release older than this one is installed. The adapter tells the label only once
   the start's own offer of the owner's servers accepted that same binding
   (being and body, checked against the binding file); refused, missing or
   of another body, there is none, which the adapter says, and the turn's
   head then says `not labelled (display name "…")`, never passing the
   display name for a label. The DMK write line is likewise chosen from that
   offer, for this harness. That offer is the final one: the standing text is
   composed from what the harness start actually runs with, once the harness
   took out what it cannot run (Codex leaves out a server its own
   configuration also defines, and the binding goes with its server), and
   again at every later start of the same session (a Codex revival or
   workspace change, a Claude restart or seat move), so a label or write line
   is never told once its server is no longer given; each turn's head follows
   the latest start too. `embodiment_label`, an owner's earlier
   parts, is accepted but never served: only checked against the derived
   label, a difference said. Then the engine, harness,
   version and model, the conversation and workspace, the project and revision
   (C11: the workspace checkout's `origin` repository as `owner/name`, else its
   directory, the short commit and branch, read by the adapter with `git` at
   open and resume; the remote's query, fragment and userinfo are cut and
   only plain name parts are told, so no credential in any of them is read
   out; "no project checkout in the
   workspace" without one), who the paired human is (below), the
   routed/peer-data and holds lines, a `daimon_status` hint only where the
   owner's servers give it, the skills line where there are plugin directories,
   the Telegram style for harnesses other than Claude, where earlier sessions
   are (no history tool yet), and the DMK line, chosen by the write route the
   owner configured (the arbiter's ruling): with a `dmk_curate` server (giving
   `dmk_remember`) read with `dmk_recall` and write only with `dmk_remember` /
   `dmk_correct`, which record the body as the author; without it, this body
   cannot write memory yet and says so to the person. A wrapper is never named
   to the model, and the model is never asked to set a source (`dmk_writer`
   stays a validated key, unused in the text);
3. the workspace's `CONTINUITY.md` (8 KiB, a regular file, framed as a
   possibly stale project checkpoint);
4. the file rule and a profile's own rule.

The paired human is one person, whom each client knows by an identifier of
its own. `human_identity` names an owner-held JSON file (a regular file only its
owner can write; an invalid one refuses the start), `{"name": "...",
"identifiers": [{"client": "telegram", "id": "..."}, {"client": "web", "id":
"..."}]}`, clients being the surfaces' names (`telegram`, `web`, `matrix`).
Without it the entry's `human` is the paired identifier on every client, unnamed,
as before. The file is read once, at start, and that same description is given
to every session. The core resolves each person's original by its surface and
identifier (`TurnInput.speaker`: client, identifier, `paired`, `evidence`, name) and the kit
writes one frame for all: `Ana (your paired human, through DaimonApp web on a
phone, authenticated by the gateway)`, or `human:ID (through Telegram, device
not known; not your paired human: who wrote it is not known)`. What a person
wrote with is what the client that sent it said of itself (`client` of a web
original: DaimonApp web, Holodeck or voice, with its class of device; told after
its door where it differs, `DaimonApp web with Holodeck on a headset`; kept as
`SurfaceEnvelope.client`, given as `TurnInput.client`, contract 1.23); what a
door does not carry, as a device in Telegram, is told as not known. "Authenticated" is said only on positive evidence:
the entry records on every person's original what its door said of the author,
`SurfaceEnvelope.author`: `carried`
where the door carried the identifier, `presumed` where it carried none and the
entry wrote its paired human by default (a DaimonApp submission without an
author, a Telegram update without `from`). Presumed reads `human:ID (through DaimonApp web, device not known; presumed
to be Ana, your paired human: that door carried no author, and
nothing authenticated who wrote it)`. A Tribu mention names no author: the
entry keeps it under the tribe member's own identifier (`human:tribe-member`,
`model::TRIBE_MEMBER`, never one of the paired human's), with nothing said of
evidence, so the record holds no value an earlier release cannot read and an
earlier release reads it as someone who is not the paired human. The core
tells it apart by that author, and a mention an earlier entry kept under the
paired human's identifier by its Matrix surface and `tribu:` key. Wherever its
author is told again it is a member of the tribe, never the paired human: the
prompt and a steer read `A member of the tribe (through Matrix; who wrote it is
not recorded, and it is not presumed to be your paired human)` (with or without
a paired human described, also after a restart), the record after a compaction
names `a member of the tribe (who is not recorded; not your paired human)` and
never lists what they said among the human's decisions, and a member gives a
turn no human authority: a consultation it opens names no human original and
is attributed to the conversation. One decision in the core
(`human_authority`) says whether an original carries the paired human's
authority: a person's original, not a member of the tribe's (also a mention
an earlier release kept under the paired human's identifier) and, where the
paired human is described, under one of their identifiers. Every path asks
it: the turn's authority to consult, a consultation's link back to its human
original (one an earlier release opened for a mention gives the next hop
none), the corrections a return carries (only the paired human's own later
words, never a mention or another person's), and the decisions the record
after a compaction keeps. An original kept
before the field (no envelope, or one without it) is not recorded, and reads
neutrally (`whether the door carried it was not recorded, so it is not known to
be authenticated`): absence is never taken as carried. A routed original keeps its attribution. Inputs of
one turn from different places each name their own.
Each submitted turn (not a native goal continuation, nor a steer, which
carries its speaker but no situation) begins, after the standing identity, with
`[Now: TIME. Place: PLACE. This body: LABEL.]`: the time it was prepared, where
its inputs' answers go and who reads them (or "each message names its own"),
and the label of the harness it runs (without one, `not labelled`, with the
display name said as such). The kit keeps no turn text: a turn keeps its facts
(its inputs, attachments and pictures, the seed, the continuity block, what is
told of the previous turn's end and the time it was prepared), and one
function (`render::compose`) writes its text at each send, reading from the
process that receives it then the label of that process's offer and whether
the standing identity is still owed. A turn sent again (to another seat
after a refusal before work, to a revived process, or a continuation in a
new process) is told the body it reaches, with the same inputs, time and
pictures. A goal continuation is a kind of content, composed the same way.

Without the entry's base context (a raw open request) only 1 and 4 are given.
With it, a turn that ended at a quota boundary after work, was stopped or has
an unknown outcome is told in the next prompt. An adapter tells the core where
the harness keeps the transcript (Claude Code's `.jsonl`, Codex's rollout), and
the seed of the session that follows names that path.

**A prompt that was refused before any work** (for quota, or by a busy provider)
stays in the history of Claude Code and of Codex, so the model reads it again
beside the one it is given next: once for each seat that refused it and for each
turn refused before. Nothing is taken out. The next prompt, in the same turn or
the next one, begins by saying so (`context::refused`): how often it was
refused, as far as the adapter's journal knows ("at least" where it counts turns
that ended refused; the step of a goal in an earlier turn is not counted, since
nothing tells one that was refused from one that never left), and that a copy or
an interruption mark that those tries left is no further request. It says no
more: which message was refused, and whether the person repeated one or asked
for a Stop, is not known there. Without a refusal the prompt has nothing of this. For the harnesses of the other adapters it is not known that they keep
such a copy, and they are told nothing. The conversation's own record has the
message once: the history tool, the seed and the memory's harvest read that.

Identity first: Claude (`--system-prompt`, an unrecorded custom prompt through
the Agent SDK bridge) and Codex (`baseInstructions`, on `thread/start` and
`thread/resume`) take the standing text instead of their own base prompt,
followed by the reviewed appendix of `adapters/{claude,codex}/identity-first/`
(compiled into the adapters) for the installed version (and Codex model): the
exact one, else the newest older, else the newest. Without one (an unknown
version, a Codex model with no capture) the text keeps the append placement,
said on the adapter's error output. Neither harness records a base prompt it
takes over a resumed thread, so each native operation that carries one leaves
a receipt once the harness answered it (Codex's `thread/start` or
`thread/resume`, every attempt; Claude's start, after its `initialize`): one
line of `identity-placement.jsonl` in the adapter's state directory (past
1 MiB kept aside once as `.1`), also said on its error output
(`identity placement: {...}`), with the time, the process, the version and
model, the operation and its session (thread), the placement, the appendix and
whether it is exact, `base_sha256` of the base text the request actually sent,
`standing_sha256`, why where it was not placed first, and the outcome:
`accepted` (the harness acknowledged the request that carried that text;
`placement: identity-first`) or `failed` with the error (`identity-first not
placed`). Choosing a placement records nothing. The latest receipt is also the
`identity_placement` of `GET /v1/health`, and `/status` has a line `Identity:` when the
start was not taken, when the text was not placed first, or when the appendix is not
of the version that runs.
`--option identity-first=off` is the rollback. Antigravity takes it at its system-prompt rank (agy-sdk replaces
"You are Antigravity"; ACP appends). Check the appendices against an installed
harness with `scripts/harness_identity_appendix.py` (copy it with
`adapters/{claude,codex}/identity-first/` into the release, same layout).

## The files that direct a conversation (`direction`)

```json
"direction": {"files": ["RULES.md", "HEADING.md"], "resume": ["PLAN.md", "/path/to/STATE.md"]}
```

`files` are what directs the conversation (its role, its rules, where it is
heading); `resume` lists where its work goes on from. At most 8 are given in
all. A relative path is one of the workspace. A new session has them with its
first prompt, one that is started again with its next prompt, and each
compaction of the harness gives them again, as they are then: the texts of
`files` whole, up to 32 KiB together, and then those of `resume` that still fit.
A longer one of `files` is cut where the room ends, with its path to read the
rest; one that has no room, is not UTF-8 text or is over 4 MiB is only named, with
its size and digest. The receipt says of each whether it was given `whole`,
`cut`, as a `pointer` or `unread`, and all but the first are gaps. They are read
at that moment, so nothing is restarted to change them. Without the setting, the goal (whole up to
16 KiB) and the Gateway's record come back all the same. The standing identity
and the duties of `role` are the session's system text, which a compaction does
not touch. `GET /v1/health` has the latest receipt and what is pending under
`compactions` ([core-spec](core-spec.md), *Continuity after compaction*).

An earlier entry refuses `direction`: `rollback-check` names it. The receipts are
lost there, not the work (`tests/core_routes/direction_checks.py` takes a
conversation there and back when it is given an earlier release).
## The host's projects (#1914, `src/project.rs`)

The settings of projects are in a file of their own, `projects.json`, beside
`entry.json`, and in no other place: one of them in `entry.json` is refused with
its name. A Topic with no such file has no project; one that is there and cannot
be read stops the opening. `open_topic.py` gives a new Topic its model's.

`projects_registry` names one owner-held JSON file (a regular file only its
owner can write), the same for every entry of the host and read at each use: a
project is added, renamed or removed with no restart.

```json
{"schema": "daimon.projects/v1", "projects": [{
  "id": "my-project", "aliases": ["My Project"],
  "repository": "https://github.com/ORG/my-project.git", "ref": "main",
  "source": "/path/to/a/local/clone",
  "compare": ["scripts/check_direction.py"]}]}
```

`source` is any local clone, and is only read. What it lacks is fetched into a
bare repository of the entry's own, `projects/ID.git` in its directory, which
borrows the clone's objects: the command a session is given to read a file
names that one, where every commit is. One fetch brings at most 512 MB, what it
leaves when it is cut is removed, and a repository of more than 1 GB is begun
again. `compare` (optional) lists paths whose change makes the
guide change though the map does not link them; they are never read or run. A
list that is not valid is used for nothing and is named in the refusal.
`map_from` (optional) names the listed project whose guide holds this one's
map, when the map is in another repository: the guide is then this project's
own files at its commit and that project's guide at its own, the revision is
written `COMMIT+PROJECT@COMMIT`, and both are compared. One level only. It is
the owner's word: a link to another repository is never followed, and without
`map_from` it is told as a gap.

What the guide is, the project declares: `AGENTS.md`, `NORTE.md` and the
relative links of `NORTE.md` (a link with `#section` is the block that governs,
and what that block links is compared and named). A session is given at most
48 KiB, governing parts first; what does not fit is named with the command that
reads it at that commit. A symbolic link, a path outside the repository, a file
that is not text and a missing one are not given, and are told as gaps.

A project's repository is not trusted to speak for anybody. Its text is indented
under the entry's own lines, whatever it uses to end a line, and its names are
written with their control and invisible characters escaped, at most 200 bytes
each. All the gaps take at most 4 KiB and at most 20 changed files are named;
the entry keeps at most 256 KiB of a guide while it reads it. What git complains
of goes to the service's log, not to the session.

`consult` and `register_worker` take `project`, and a session of the old engine
names it in the first line of its request, `[project: ID]`. What happens with a
request about a project is in *One project for each conversation* below.

| State | Way out |
|---|---|
| Unknown project | Refused, or answered to another entry's request, with the known ids: ask again |
| The list is missing, invalid or not the owner's | The same refusal says why; turns of a conversation that has a project go on, `UNVERIFIED` |
| The origin does not answer | The last commit here is given, `UNVERIFIED`; it is asked again after a minute |
| No `NORTE.md`, or one still to be completed | The guide is what there is, and the gap is told |
| The guide changed under a result | It is delivered once, `NOT CURRENT` with the files: whoever asked decides whether to ask again |
| The comparison at the return does not end | After 60 seconds the result is delivered `UNVERIFIED` |
| One link cannot be read | Only that one is lost: a gap, and the result is `UNVERIFIED` |
| A fetch is cut or too large | As an origin that does not answer; nothing of it stays |
| More links or files than are read | A gap; what is not read is compared by its directory, or the result is `UNVERIFIED` |

The project of what is under way is lost in an earlier release, not the work
(`tests/core_routes/project_rollback.py` takes a conversation there and back).

## One project for each conversation (#1784)

A conversation has one project or none, for good (ADR 0013).

```json
{"projects_registry": "/path/to/projects.json", "project": "my-project",
 "project_conversations": 3, "project_rest_ms": 600000}
```

All of `STATE/projects.json` is optional, and `project` needs `projects_registry`.
`project` is the one this conversation works for; without it, it has none, as
an arbiter's. It does not depend on `arbiter`: whoever is asked about a project
it does not have keeps a conversation apart for that project, and answers in its
own name. `project_conversations` is how many turns may run at once in all of
them, the main one's among them (3: a person can be answered while two projects
are ruled on). `project_rest_ms` is how long a project's harness stays up with
nothing to do (10 minutes); its next request starts it again in the same native
session.

The `project` tool says which project the conversation has, which there are and
how the conversation of each one stands. A person's words about a project are
passed on with `consult`, `project` and no `to`; a message only its writer may
see is not, and its answer says that no project guide was applied.

`GET /v1/health` has them under `projects`: `conversation` (the project it has,
the first one that waits for what is open), `kept` (each project's: its session,
whether its harness is up, what waits and why, what is open), and the figures to
set the time by, `resident`, `sessions`, `history_files` and `history_bytes`.
Nothing deletes a history. `/status` says which projects work or wait.

| State | Way out |
|---|---|
| Asked about a project with no name given | Answered in the main conversation; an arbiter's answer says that none was named: ask again with it |
| More turns than `project_conversations` | The rest wait, the oldest first; `kept` says for what |
| `project` is given to a conversation that worked for none, with something open | The entry starts with none; the person is told once what is open, and it has it by itself, in a new session, when nothing is. A message that ended with no answer holds nothing. Meanwhile the project can be asked |
| `project` names another one than the conversation has, or none, or `projects.json` is not there or cannot be read | It does not open, and nothing is changed: its log and one alert (`opening_refused`) say why, and `use` from another release is refused with the same reason. Give it its project again there; its unit starts it by itself. Work of another project has its own conversation |
| The harness no longer has a project's history | It begins again once, by itself; the person and the next answer are told. If the new session does not open either, it is retried as any other, and an alert says so |
| A project's session does not open | It is retried by itself and with each request; the person is told once, with the way out: `project` with `renew` |
| A project's session is to begin again | `project` with `renew`, once nothing runs in it: neither a turn, nor a subagent or a command of its list, nor anything else by its adapter's word (`rest`). No word is not rest. Until then it serves, and `project` and `kept` (`change_waits`) say what holds it and, where that is its adapter's word or silence, for how long. The same for one that follows its parent to another harness, and for a first `project` |
| Something is open in one and an earlier release is to serve | It is work that is not at rest, and the crossing waits for its end, named as any other wait (`status`: what, for which project and since when), with one alert after 24 hours. At its first rest the Topic crosses by itself, before it takes the next request |
| That does not end | `daimon-release close-projects TOPIC "REASON"`, by a person: see below |

A project's harness is ended at rest only on its adapter's word (`rest`) that
it runs nothing: a terminal of Codex or a task of Muse keeps it up, and so does
an adapter that gives no answer.

An earlier entry never looks at `projects.json`, so its `entry.json` is the same
for both and nothing is moved. It does not see the projects' conversations nor
lose them. So the way back to it is a crossing like the way on: `daimon-release
use OLDER` asks no more than going forward. What is begun in a project's
conversation is open work: the Topic stays here, and says why and since when,
until nothing of it is open. A request that no turn had yet is not that: it is
answered there, from the conversation's own queue. For each request that was
served here, the earlier release finds a finished one with its name and does not
work it twice. Both are left for it by this release's `rollback-check --for N`,
which every launcher asks, with the entry down, before it opens an earlier
release, also after a kill or a reboot; nothing else writes them: whoever asks only
to tell it, as `use` does after it moved `current`, adds `--look`. It refuses with
a live entry, and done twice is as once. Where it fails or gives no answer the
earlier release is not opened: after its tries this one goes on, and says why.
This release takes them away before it serves, and dispatches nothing until then. Whether the
other release serves projects is what it says of itself (`takes-over`, `state`),
asked only where there is a project's conversation; until it says, nothing is
held and nothing crosses. Where the entry ended before that rest, the launcher is told
by this release that work is open (`rollback-check --for 1`), goes on with this
one, and its entry waits for the end and crosses then. An answer that was not
written for whoever asked is such work too: the entry writes it before it leaves.

`daimon-release close-projects TOPIC "REASON"` closes what is open for projects,
and what a turn has of something heard (#2189) with the requests made on that, in one Topic: it stops its entry, asks nothing of it, closes in its store what
was begun, cut and with the reason, tells whoever asked, and starts the Topic on
the release of `current`. It is for work that does not end, for a release that
does harm while it serves and for one whose entry does not start. An alert that
was being given when its unit stopped goes on with the place of the entry: it waits
for that, up to a minute, and writes nothing while another has it. It is run from
the scripts of the release that has the projects
(`$R/REL/scripts/topic/daimon-release`): an earlier one does not know it. It needs that
release's program to open its own store; without that there is only the copy in
`before/`. If someone could not be told, the Topic is left stopped and the same
command goes on (`tests/core_routes/project_crossing.py`, with each release's own launcher).

The real harnesses' own subagents, one that a
subagent starts in the background among them, are checked by hand with a
stand-in model and no account (`tests/core_routes/project_subagents_real.py`).
The same run shows that each of them, the session and the session resumed begin
with the being's identity and have its own text whole, for Claude, Codex and the
Antigravity SDK. A Codex thread resumed after those texts changed still begins
with the earlier ones: Codex adds the new ones, whole, after its history.
Codex by default lets no subagent start another: its adapter sets
`agents.max_depth` to 2, or to what the body's own configuration says if that is
more.

## The conversation's role (#1785)

`role` in the entry's configuration names the conversation's role in the
daimon. `{"name": "general"}` serves the daimon's general (integrating)
conversation: the general's duties (`adapters/roles/general.md`, or the
owner's own `"duties": FILE`, checked as the standing identity) are given with
the standing identity at every native start, and `/v1/health` shows `role`.
The Gateway's duties are tools: the `gateway` server of the owner's list with
custody `gateway_controller` (below).

## Alerts (#1824, `src/alerts.rs`)

`alerts` in the entry's configuration turns on the core's Alerts client:

```json
"alerts": {"command": ["python3", "scripts/goal_recovery_alerts.py", "--config", "/private/alerts.json"],
           "producer_id": "...", "receiving_scope": "...", "resource_ref": "...",
           "general": "CHAT:THREAD", "goal_after_seconds": 600, "body_after_seconds": 900}
```

The client looks at the conversation every 5 s. It opens one Daimon Alerts
incident per failure episode and resolves it when the episode ends. The
episodes are:

- `topic_turns`, as the old guard (`src/store/turn_failure_guard.rs`):
  three failed turns (refused before work, uncertain, or out of quota after
  work) of the current session within an hour of the newest, itself no
  older than an hour, with no completed turn after them. Stops and holds
  are neutral. Only a turn that completes after the newest failure ends it.
- `session_start`: the session did not open three times in a row. Its turns
  never begin, so no failed turn tells it. Only a worker that opens the
  session ends it, also across restarts of the entry.
- `session_held`: a process that its record names keeps it from opening, seen in
  two tries in a row, as the person is told. The action says
  what to look at before anybody ends it by hand; how often this opens counts how often a session
  waits for somebody. It ends as `session_start`, which is not opened for the
  same.
- `identity`: the session fenced as `IdentityRefused`, a standing identity
  file that is not valid (the last valid revision is served), or no valid
  revision at all. In the last case the entry still refuses to start; the
  incident is opened, written and offered first, and the next start that
  serves resolves it.
- `matrix_body`: the body the topic signs as is not verified for
  `body_after_seconds`. It needs no act of the person (`service_unavailable`).
- `loop_brake`: the loop brake paused the conversation or its active goal. It
  says why and what lifts it, as the notice in the topic does.
  `core.automatic_limit` is computed when it is not written, from what each
  adapter says of its account at the start (`account_pool` of its
  `--check-config`): 200 on one with an `account-pool` or a
  `seat-proxy`, or on a Claude one without them (its account may be of the pool
  all the same), and 500 on any
  other. An adapter that says nothing has 200. It follows
  the harness when the topic changes it. A written value wins for all;
  `/v1/health.automatic_limit` says the value in force, whether it is
  `computed` or `written in entry.json`, and why.
  The hold for failed turns (#1833) is another, and neither hides nor lifts
  this one: after three automatic turns in a row that failed, however far
  apart, what comes by itself waits in the queue (the goal, a module's rounds
  and events, returns, requests of other entries), with one notice in the
  topic. A turn failed if its end is unknown, if the harness was unavailable,
  or if the core cut it because it showed no sign of work. A stop, a hold, the
  quota (which waits for its reset), a busy harness and a turn cut at the limit
  of a whole turn, which did work, are neither failures nor successes. A
  person's message, a Resume, or a turn that completes lets it go on; a
  person's message or Resume also begins the streak anew. A failure that ended
  by itself needs no person: while held, one thing that waits is tried, the
  first of the queue or else the goal's next step, 30 minutes after the hold
  began, then 1 hour, 2 hours and every 6 hours after each failure
  (`core.failure_trials_ms`, the last one repeated; the time is stored, so a
  restart keeps it). A trial counts as any turn of its kind, passes no Stop,
  hold, loop brake or limit of the account, and chooses no account; one that
  meets the quota waits for its reset. The next one is set as a trial begins,
  so that one withdrawn before it began is followed by another. If nothing
  waits when it is due, the next thing that comes is the trial. A goal that is
  paused, or whose last step ended with no known outcome, is not tried. A
  failed trial brings no notice, however it failed; the one that completes lets
  the rest go on, with one notice that also says how many were cut. That
  number is kept with the conversation until it is told, however the hold ends
  (a message, a Resume, a turn that completes), and where nobody wrote yet,
  until the first message. The notice of the hold and
  `/status` say what is tried and when, or why nothing is, and `/status` says
  too if the loop brake holds it as well. Its
  incident is `topic_turns`, open as long as the hold and until a turn
  completes.
- `goal_recovery`: the active goal's own continuations (its revision, its
  session) keep failing for `goal_after_seconds` from the first failure
  observed. A new revision or session supersedes the chain.
- `harness_version`: the harness that runs is not the version the adapter was
  qualified with (for Claude, the one its recorded sample names, `claude` in
  `adapters/claude-contract/tests/samples/claude-tasks.json`). The turns run.
  It goes to operations, with what to do; the person is not told. It ends when
  the two match, or when the conversation goes to another harness; a restart
  that has not started the harness yet leaves it as it is. `/status` and the `harness` of `GET /v1/health` show both versions.

The contract is the old engine's `[goal_recovery.alerts]`:

- The same operator command receives one `daimon-alerts/v1` projection on
  stdin and answers with the service's receipt; writing, answering and
  ending fit in 8 s.
- Revision 1 opens the incident; revision 2 resolves it with the same
  provenance.
- The operator helper's private configuration must name the same
  `producer_id`, `receiving_scope` and `resource_ref` (it checks them).

Delivery (`alerts.json`, written whole, synced, then renamed into place
and its directory synced):

- Each decision (its incident id, its exact projection and the general's
  notice) is written before it is offered anywhere. A state that cannot be
  written delivers nothing until it is.
- `alerts.json` holds only the four kinds that every entry knows
  (`topic_turns`, `identity`, `loop_brake`, `goal_recovery`): an entry refuses
  to start with one it does not know there. Every other kind, `session_start`
  and any new one, is kept in `alerts-later.json`, in the same form, so a new
  kind never keeps an earlier entry from starting nor blocks a return to it.
  An entry from before that file leaves it as it is: an alert still owed there
  (`rollback-check` names it in `notes`) is delivered, and its episode closed,
  by the next entry that reads the file. A later entry's kind that this one
  does not know is delivered as it was written, and its episode is kept open
  for an entry that knows it. `src/alert_store.rs`.
- Deliveries wait in an ordered outbox, apart from the episodes in
  progress, so an episode that ends and comes back opens again. Each
  destination takes them in order: a resolution never goes before its open
  there.
- An incident has one destination for its whole life (#1848 r3): the
  general named when it opened, kept with the episode in `active` (`to`,
  `pinned`; `to` absent with `pinned` is a decision to tell no general).
  Its resolution goes there too, even when the configuration now names
  another general or none; a changed `general` applies to new incidents
  only. Each outbox row carries its general (`to`) and is never redirected,
  nor marked told unless it was journaled: a resolution the old general
  cannot take stays owed there, for reconciliation. (An episode written
  before `pinned` existed resolves to the general named now.)
- A general that refuses a notice holds back only its own later notices in
  that pass (order is per destination); other generals are still told. A
  checkpoint that cannot be written stops the whole pass.
- An episode in `active` is the local view, not the service's: its open
  may still be in the outbox, not yet accepted. A resolution can likewise
  still be owed in the outbox after its episode left `active`.
- A start refused for the identity reports only once the entry holds the
  conversation's writer lock and the flag names it the owner: a blocked
  duplicate leaves the serving producer's state alone.
- Each acceptance is written at once. A crash before that replays the same
  content under the same key (the service's upsert, the journal's key).
- The outbox holds 64. Past that no new episode opens (counted in
  `overflow`, logged) until there is room; a resolution always has its
  place.

Each stage is also given once to the daimon's general conversation
(`general`, unless it is this conversation). It goes as an `alert` return
journaled for whichever engine owns the general
(`FlagStore::journal_for_owner`, never a direct admission), with
`module: "alerts"`. The general's new-core entry takes it as the alerts
module's message, as routine attention (#1840): it never lifts that
conversation's loop brake or ends a goal's wait. The old engine retains it
as an attention return. Nothing is started, retried or replayed. Journey:
`tests/core_journeys/j_entry_alerts.py`.

The person is told of a `topic_turns` episode too, once, in the conversation
itself: the cause in plain words, that the messages are kept, and the way out
(`/renew`, or for an account at its usage limit, that it answers again once
the limit resets). After a refusal or a quota cut it leaves whether a message is
sent again to that message's own notice. One line follows when it answers again. The core keeps
which incident was told (`told:topic_turns`), so a restart repeats nothing;
an episode that ends before it was told is not told. The other episodes are
not sent to the human by this client. Journey: case F of
`tests/core_routes/topic_rows.py`.

Rollback to an entry without the client (for example to 4103bc9b):

1. Quiesce: stop ingress on the affected entries, including the receiving
   general's, and require #1840's rollback gate (`rollback.safe`) at rest
   there.
2. Restore the matching entry configuration with the binary. Remove
   `alerts`, `core.automatic_limit`, `core.human_goal_limit` and any
   `core.background_report_ms` (#1846); the earlier `Config` and `Tunables`
   deny unknown fields.
3. Keep `alerts.json` and `alerts-later.json` and reconcile each destination by actual receipt.
   An `outbox` row is owed to the service while `accepted` is false (an
   open not yet accepted, or a resolution) and to its general (`to`) while
   `told` is false (possibly a stage the service already accepted). An
   `active` episode is open locally; it is open at the service only once
   no outbox row for its open is still unaccepted, and its general is its
   `to` (or the configured one when not `pinned`). Resolve each at the service (the
   stored revision-2 payload where there is one) and give each general what
   it is owed, or hand them to the old engine's client, before the file is
   retired.

## MCP servers of the owner (#1630)

`adapter.mcp_servers` in the entry's configuration names one list of MCP
servers for the harness that serves the conversation; without the entry, the
adapter takes it as `--mcp-servers FILE`. Only the owner's configuration
selects them: no session, message or model can. The kit
(`adapters/kit/src/servers.rs`) reads the list and each adapter only writes the
result in its harness's own format. The file is JSON, private to the user
(mode 0600):

```json
{"servers": [
  {"name": "daimon_drive", "command": "/opt/daimon/bin/daimon-drive", "args": ["mcp"],
   "env": {"DRIVE_TOKEN": {"file": "/opt/daimon/private/drive-token"}},
   "tools": ["drive_whoami", "drive_search"], "harnesses": ["claude", "codex"]},
  {"name": "dmk_recall", "command": "/opt/daimon/bin/recall-mcp",
   "custody": {"kind": "dmk_recall", "binding": "/opt/daimon/private/dmk.json",
               "being_ref": "BEING", "body_ref": "BODY"}},
  {"name": "home_publisher", "command": "/usr/bin/python3",
   "args": ["/opt/daimon/adapters/home/home_publisher_mcp.py"],
   "custody": {"kind": "home_publisher", "chat_id": 100, "base": "https://home.example.org",
               "grants": "/opt/daimon/private/home-grants"}},
  {"name": "docs", "url": "https://mcp.example.org/mcp"}
]}
```

| Field | Meaning |
|---|---|
| `name` | Letters, digits, `_` and `-`, no `__`, used once. `daimon` is the controller's and is refused |
| `command`, `args` | A stdio server; the command is an absolute path. Arguments are visible on the host: no secrets there |
| `url` | Instead of `command`: an HTTP server, `https` or loopback `http`, with no credentials. It takes none of the fields below except `harnesses` |
| `env` | Variable → `{"file": PATH}`, never a value. The file is the user's own, mode 0600, with one name and no link |
| `tools` | Only these tools exist for the harness (default: all) |
| `harnesses` | `claude`, `codex`, `goose`, `antigravity`, `muse` (default: all) |
| `custody` | A check that must hold, below. The kit writes what it checked into the command line itself; `args` that select the same thing are refused |

| `custody.kind` | Fields | Adds to the command |
|---|---|---|
| `private_file` | `path` | the path, last |
| `shared_skills` | `directory` | the directory, last |
| `dmk_recall` | `binding`, `being_ref`, `body_ref` | `--binding`. A body that begins with a harness name is given to that harness only ([DMK of a topic](#dmk-of-a-topic-one-body-per-harness)) |
| `home_publisher` | `chat_id`, `base`, `grants` | `--base`, and `--credential GRANTS/TOPIC.json` for the conversation's own topic. Another chat does not get the server; a topic without a current grant is left out |
| `matrix_chat` | `connection`, `observation`, `being_ref`, `embodiment_id`, `incarnation_id`, `messaging_socket` (the body's tribe socket, only when it is not beside the socket it is observed on), `object_tool_schemas` (default false) | the connection is the whole command, plus `mcp`: give no `command` |
| `gateway_controller` | `config` (the Gateway's configuration), `chat_id` | `--new-core-mcp CONFIG CHAT:THREAD` for the conversation's own topic in this chat; another chat does not get the server. The Gateway serves the general's duties only for its configured general while the flag names `new` (#1785, `src/app/new_core_controller.rs`) |

They are the checks the old engine makes when it registers the server. For
`shared_skills` and `dmk_recall` that is all: the old engine also checks each
skill file and each memory answer as it serves them, and here that is the
server's own task.

Every stdio server starts through the adapter's own helper (`--mcp-exec`). Its
environment is `PATH=/usr/bin:/bin`, the harness's `HOME` and the variables of
`env`, nothing else of the harness's. The helper reads the files, filters the
tools, replaces the configured values by `[redacted]` in what the server
answers (an answer with one in an object's key or a protocol field becomes a
fixed error; request ids are never changed) and discards its standard error, so the harness, its configuration and
every command line hold only paths. A reference is a file and not the name of a
variable: the adapter's own environment is empty, and the harness's is readable
by the model's tools.

A malformed list refuses the start. Afterwards the list is read again at each
native start: a server or a tool taken out of it is not given any more, and
while the list cannot be read none of its servers is. One whose program, secret
or custody is missing, whose name the harness already uses, or which does
not fit with the ones before it (64 KiB for all, as given to the harness) is
left out and the conversation goes on. Reasons name
fields and positions, never a configured value. `GET /v1/health` gives in
`mcp_servers` what the running harness was started with (the adapter writes it
to `mcp-servers.json` in its state directory): `configured`, `left_out` with
its `reason`, or `not_selected` for this harness or conversation. `configured`
means the harness was given the server, not that it loaded it. Where the harness
itself says which servers it connected (Claude), each also has `connected`,
asked before every prompt; it is never deduced. A server that is not connected
never holds a turn, whichever it is: the model is told in every turn while it is
missing, and `/status` says it. The person is sent nothing by itself. It is
no reason to end the harness's process either, which may still connect it: one
that connects late, or comes back, is in the next prompt of the same process.
A server has a minute to connect. One that Claude gave up is started apart
first, and Claude is told to connect it again only once it answers there: until
that connection ends Claude reads nothing more, a Stop neither. One that ends at
once is tried so in every turn; one that hangs, in the background, ten minutes
after the last trial ended. A trial ends with a Stop and before a new Claude
starts, so that two of one server never run together. One over HTTP that hung is not tried again before
Claude's next start. Claude's own wait is set by two variables that it does not
document for this: `claude_servers_real.py CLAUDE` in `tests/core_routes` says
whether a new version still takes them.
`core` tells the same of the core's own server, `daimon`. With
`provided_by: harness` it is the harness's own definition of that same server
that runs (Codex, below). The entry reads the reports and the processes of the
adapter it started last, in the state directory that adapter's arguments give
it; each report names its harness, and one of another harness or of an earlier
start is not shown. The entry removes no report, and an adapter writes or
removes only a file that is a report: an owner's list at that place stays.
`harness` is what the harness said of itself at its latest start (Claude): its
`version`, the `qualified` one, and the `models` and `commands` it offers. For
Codex `skills` is what the harness itself listed (`skills/list`) for the
thread's workspace at its latest start: name, scope and whether it is enabled, or that the question failed (`error`,
with its code and none of Codex's words).

**Codex** merges a thread's servers into those of its profile and project. With
a list, even an empty one, the adapter reads that configuration before it
starts or resumes a thread and turns every server of it off, and the plugins
and apps with them. A listed server that Codex's configuration defines too, with the
same command, arguments and variables and nothing else (or the same `url`, also where Codex's names its
`enabled_tools` or `disabled_tools`, which it keeps and the health repeats), runs once: Codex's stays
on, with the owner's approval, and the health says so. Not one that signs as the
Matrix body (`matrix_chat`, `dmk_curate`, `matrix_foundation`): Codex's own
definition has no check before each call, so the listed one runs over it. Any other listed server
whose name Codex's configuration also defines is left out (the two would be merged); the controller's name there
refuses the start. Without a list nothing changes. The owner's selection also
approves the listed tools (`approval_mode`): under `never`, the default, stock
Codex refuses every tool that declares no annotations (#1633).
The same `url` alone does not make a server the same one: the two definitions have to be
compatible, and each tool list that a layer of Codex's configuration names (`enabled_tools`,
`disabled_tools`, when not null) has to be the one in effect. Any other is left out.

**Antigravity** (#1629) has no setting that turns off its own servers: in `agy`
1.5.30 `--gemini-dir DIR` hides the user's, but the first turn still starts those
of the workspace, and 1.5.32 names no switch for them either. So with a list,
even an empty one, the adapter starts or moves the session only where it finds
no `mcp_config.json` with a server the list does not name, no `plugins/` with
anything in it and no `plugins.json`: in `config/` of
the user's directory (`--gemini-dir`, `ANTIGRAVITY_GEMINI_DIR` or
`HOME/.gemini`), and in `.agents/` and `_agents/` of the workspace and every
directory above it. Otherwise the session does not open, and the reason names
the place. `agy` 1.6.0 starts the servers of those files with its default
customizations or without them (below), so a server the list names (`daimon_drive` in the owner's
`HOME`, for example) is left to it: it is not given again in the session, and
its tools are granted like the others. A listed server that signs as the Matrix body is not left to it: agy's own
would sign with no check, so the session does not open. The list selects by name: where agy's
file defines a name the list also names, agy's definition (its command, its
environment) is the one that runs, not the owner's. The look is taken at each start, not
while the agent runs. Where
`agy` asks for permission, only the tools of the list are granted, whether
called as `mcp_SERVER_TOOL` or through `call_mcp_tool`.

`agy` 1.6.1 writes an empty `config/mcp_config.json` in its user directory at
every start, and the adapter refuses an empty file.
So that file holds `{"mcpServers": {}}`. If it is deleted or emptied, the
entry stops opening sessions (OpenFailed) with "the agent would start others
too": check it first (Ratios, 2026-12-19).

agy keeps its default customizations: its builtin skills and its builtin
`swarm` plugin, which its Orchestrator mode (plan and execute, teamwork) works
with. As every harness, it keeps its native skills unless they compete with the
shared skills, memory or orchestration. In `agy` 1.6.1 none of them declares an
MCP server (the `swarm` plugin brings a local board, `swarm_board`, as a
sidecar), and with a list only the list's tools are granted anyway. The owner may turn
them off, with a list or without one:

```
--option customizations=default   the default: agy's own skills and plugins
--option customizations=none      passes --include-default-customizations=false
```

Any other value refuses the start. Adapters released before this option
ignore it and pass `--include-default-customizations=false` whenever there is
a list, as #1629 made them do.

The options of this profile: `model` and `effort` (selected in every native
session and read back; a change is a new start of the adapter; a name as
`agy models` gives it, `gemini-4-neon-high`, is the model and its effort, and
one agy does not offer refuses the session at once),
`attachments`, a directory where each original is named by its SHA-256, from
which the images of a message are read; the entry fills it and names it in the
adapter's command line (#1554); `account`, for several accounts (#1691, below);
and `customizations` (above).

**Muse** (#1631) refuses servers given per session, so each listed server is a
setting of its process (`muse serve -c mcpServers.NAME={...}`), and Muse starts
it only in a trusted workspace (`--trust-workspace`). There it also starts the
servers of `muse/settings.json` (in `XDG_CONFIG_HOME` and `HOME/.config`) and of
the `.mcp.json` of the workspace and of the directories above it in the same
repository; in 1.4.29 no argument turns those off. So with a list, even an empty
one, the session opens or moves only where none of these files has a server that
is not `"enabled": false`. Then the adapter asks Muse what it runs
(`mcpServer/readInventory`), after each start and before each turn: a server
that is not of the list, a plugin's for example, opens nothing and refuses the
turn. The 3D and image tools (#1555) are a server of the list:

```json
{"name": "muse_3d", "command": "/usr/bin/node", "harnesses": ["muse"],
 "args": ["/opt/daimon/adapters/muse/generation-mcp.mjs", "--binary", "/opt/daimon/bin/muse",
          "--home", "/home/daimon", "--model", "muse-wonder-1.0-contributor", "--workspace", "."]}
```

Muse starts its servers in the conversation's workspace, which `.` names. Each
package these tools save is written down in `.muse-3d-jobs.jsonl` there, by
its job. A package goes out with the outcome of the turn whose
`generate_3d_model` or `check_3d_job` gave it, as the result of the tool names
the job: the model, its preview, the concept image and its companions (#1555).
The job's receipt, which the old engine sends as a file too, stays in the
ledger. Every other package that is new there is told once with its place in the
workspace and not sent: of a turn that did not complete, of Muse's own turn, of
a tool that ended after its turn, or saved while the adapter was down.
`check_3d_job` sends it to who asks. The jobs already sent or told are kept in
the state directory (`muse-jobs-*.json`, 1000 beside those the ledger still
has); without that file, what the ledger has when the session opens is known. A
crash just after a notice can repeat it.
An adapter that learns of a file declares it by giving the kit
`Native::File {path, name, digest}` during the turn.

Every harness sends a file by naming it in its answer, on a line of its own:
`<daimon-file>PATH</daimon-file>`, absolute or from the workspace. Its standing
text says so (`RULE` in `adapters/kit/src/files.rs`), and a resumed session gets the
standing text of today: Claude would go on with the one it recorded first, so the
bridge asks it not to record one. Only the turn's own words
make a file the turn's: when it ends, the kit reads the names from the very
texts it publishes as the answer, takes those lines out and declares the files
with the completed outcome, a private copy of each where the core gave a
directory. Commentary beside an answer, and a draft that was given up, send
nothing; commentary that is all a turn said is its answer. One that is missing
or outside the workspace is declared as it was named, and the core tells why it
is not sent. The line counts only at the start of a line and outside code
blocks, so a quote or an example stays text. No message or draft shows the
line. One that is not whole is text and stays, except at the end of a draft that
is still being written. A turn that was asked to stop sends no file, however it ends, and neither
does text outside any turn: each file they name is told once with its place.
The `<daimon-result>` declaration cannot carry this: it is one valid block with
its requests, read alike by both engines. Qwen and MiniMax read their standing
text with the first prompt only, so a session that already took a turn is not
told of the line.
The options of this profile: `attachments`, as for Antigravity (the images are
also written to `telegram_images/` in the workspace, for the tools that take a
path); `lean-resume-tokens` (1024 to 4000000), the old engine's
`lean_resume_tokens`: a session whose last model step carried that many tokens
is left on disk as history and the next turn goes on in a new one, led by the
topic's `CONTINUITY.md`, its goal and its last six exchanges. It waits while work in
the background or a schedule of the session can still report. The core keeps the
id it knows, and the adapter writes the one in use to
`muse-session-ID.json` in its state directory. That file also says whether the session had a prompt, for
Muse removes one that never had a turn and the adapter then opens another. It is
written before the first prompt is sent, which is refused where it cannot be;
where the file is damaged the conversation does not open. The model is fixed, and every turn needs the
subscription account (`account/read`): with an API key it is refused before work.
`--native` must be a fixed release of Muse, not its launcher, which updates
itself.

**Claude**, profiles `agent-sdk` and `sdk`, always runs with
`--strict-mcp-config`, list or none: it starts the servers it is given and no
other. Checked on 2.1.346: without it Claude starts the servers of the user,
of the project, of the project's local settings, of a plugin, of an agent's
file and the account's claude.ai connectors; with it, none of them, also on a
seat of the pool that has plugins and connectors. A plugin's skills stay. The
configuration is written and the servers are checked at each start of Claude:
the first turn on a seat, a resume, a workspace change and a move to another
seat. With an account pool Claude starts with the first turn, so the report is
there from then on. The owner's selection approves each given
server whole (`--allowedTools`), which has no other tools than the listed ones.
This matters where the option `permission-mode` is not its
default, `bypassPermissions`; the controller's own tools are not approved by it.
Claude loads the tools of its servers on demand (`ToolSearch`).

**Claude's plugins and settings.** The same two profiles read no settings of the
seat, the user or the workspace (`--setting-sources` empty), so no plugin and no
hook of theirs loads. The seats of our pool bring `pyright-lsp`,
`rust-analyzer-lsp` and `claude-for-nonprofits`. What Claude Code itself
carries stays: its `cc-plugin-…` plugins and its own skills. The owner gives
plugins with `adapter.plugins` in the entry's configuration, a list of absolute
directories (`--plugin-dir DIRECTORY` of the adapter, once for each):

```json
"plugins": ["/home/daimon/.agents/skills"]
```

A directory with a `.claude-plugin` is a plugin. Any other is a catalog of
skills, and Claude gets it as the old engine gives it: as the plugin
`compaii-shared`, made in the adapter's state directory of links to the skills,
so it follows the catalog. At each start of Claude the directory must be the
user's own and writable by nobody else, and so must everything below it (the
user's own group may write there, as in the old engine), and no link may lead
out of it. A skill of a catalog may itself be a link to where it is kept: then
the same holds for that directory. A plugin that does not pass is left out, and of a catalog only the
skill that does not; the conversation goes on, and `plugins` in
`GET /v1/health` gives the state and the reason (`plugins.json` in the state
directory). A relative path, or a profile that takes no plugins, refuses the
start.

A plugin may hold skills, commands, agents and plain files. One that has hooks
or anything else that runs on its own (monitors, language servers, an unknown
part or manifest field) is left out: the plugin the old engine gives Claude has
none. The hooks a skill names in its own header run while the skill is in
use, as in the old engine. The MCP servers of a plugin do not start
(`--strict-mcp-config`).

**Native capabilities (Claude and Codex).** Each harness runs with all it
has unless a capability conflicts with a piece of ours (Nicolás, 2026-12-20).
Claude keeps subagents, background shells, skills, the owner's plugins, web
search and fetch, todos, workflows, slash commands, pictures and compaction;
Codex keeps subagents, web search, its skills (`~/.agents/skills`,
`$CODEX_HOME/skills`), image generation, apply_patch and the plan tool. Off,
each for its conflict: Codex's memories, always (DMK is our memory, read
through the DMK MCP server); Claude's fast mode
(`CLAUDE_CODE_DISABLE_FAST_MODE`), billed to extra usage; the settings files of
the seat, user and workspace (hooks, key helpers, instructions, servers); the
plugins and apps of Codex (servers beside the owner's selection). Claude's
auto-memory also competes with DMK, but daimons of the new core write durable
feedback there today, so it stays as it was until that moves to DMK:
`--option auto-memory=off` turns it and auto-dream off. Codex's sandbox is the
one its own configuration gives (`sandbox_mode`) unless the owner chooses one
with `--option sandbox=read-only|workspace-write|danger-full-access`.

**The other profile takes no list.** A profile whose harness is not proven to
start only the listed servers refuses to start with one, even an empty one:

`goose`, which is pending for the next stage (#1632, do not start before
Nicolás launches it); it needs the same proof with its real program.

### Shared skills for harnesses without plugins

Claude takes the owner's skill catalog as a plugin (`adapter.plugins`).
Antigravity and Codex take no Claude plugin, so the catalog is given to them
as one more MCP server of the owner's list:
`scripts/core/shared_skills_mcp.py --skills DIR`, with one read-only tool,
`shared_skill`. Without a name it lists the catalog (name and description);
with a name it gives that skill's `SKILL.md`. This is what the old engine's
worker gave agy (`adapters/acp/shared-skills.mjs`), with the same bounds:
a catalog of this user's that others cannot write, at most 128 skills, and
32 KiB per skill. Nothing outside the catalog is given.

```json
{"name": "shared_skills", "command": "/usr/bin/python3",
 "args": ["-I", "-B", "RELEASE/scripts/shared_skills_mcp.py", "--skills", "/home/debian/.agents/skills"],
 "harnesses": ["antigravity", "codex"]}
```

### DMK of a topic: one body per harness

DMK's reader answers as the body its binding names, so every topic gets the
`dmk` server with the binding of the harness that serves it: body
`HARNESS:HOST:BEING` (`codex:itaca:compaii`), the being's own `being_ref`
and pools. A `dmk_recall` custody whose `body_ref` begins with a harness name
is given to that harness only; for any other it is left out with
`custody: body_ref names the body of another harness`. That is what a `dmk`
entry copied from another harness's topic gets, instead of reading under the
other body's name.

The bindings are the Gateway's carried files
(`~/.config/daimon-deploy/gateway/carry/`, copied into every release; see
[daimon-deploy](daimon-deploy.md)), one per harness body:

| Harness | Body | Binding |
|---|---|---|
| `claude` | `claude:HOST:BEING` | `CUR/claude-dmk.json` |
| `codex` | `codex:HOST:BEING` | `CUR/codex-dmk.json` |
| `antigravity` | `antigravity:HOST:BEING` | `CUR/agy-dmk.json` (the old engine's name, kept) |
| `muse`, `goose` | `muse:...`, `goose:...` | issued when the owner gives that harness DMK |

`CUR` is `/srv/development/debian/releases/daimon-gateway/current`. A body's
binding is issued from one the being already has, never over another file
(`scripts/core/topic_dmk.py`, from a DaimonApp checkout):

```sh
C=~/.config/daimon-deploy/gateway/carry
python3 -I -B scripts/core/topic_dmk.py bind --from $C/agy-dmk.json --harness codex --out $C/codex-dmk.json
# the serving release has no copy until its next build: issue it there as well
python3 -I -B scripts/core/topic_dmk.py bind --from $CUR/agy-dmk.json --harness codex --out $CUR/codex-dmk.json
```

The topic's `mcp-servers.json` has the `dmk` server with the DMK runtime's
`dmk_mcp.py` as its command (the same as the old engine's `sharedMemory`), and
`select` points it at its harness's binding, keeping a copy of the list:

```sh
python3 -I -B scripts/core/topic_dmk.py select --list $ST/mcp-servers.json \
  --harness codex --binding $CUR/codex-dmk.json --backup .before-dmk-$(date -u +%Y%m%d)
```

The adapter reads the list again at each native start; an entry restart makes
a running conversation take it at once.

DMK's own MCP server (`dmk_mcp.py`, which is `hmk_mcp.py`) only reads: it has
`dmk_recall` and its alias `hmk_recall`, both `readOnlyHint`, and the binding
schema has no mode that adds writing. The old engine let Claude write through
Bash with the owner's `dmk` wrapper (`~/.local/bin/dmk`, the profile's
`hostToolDirectory`): it runs any DMK runtime script by name on the pool, with
no body attribution of its own, and only full-access Claude turns had it
(`adapters/claude/gateway-worker.mjs`). Codex in `workspace-write` cannot use
it (below), and agy never had it.

So the write route is one more server of the list, for every harness:
`scripts/core/dmk_curate_mcp.py` (in the core package as
`scripts/dmk_curate_mcp.py`), under the same `dmk_recall` custody and binding
as the reader. The harness starts it with its other MCP servers, outside its
command sandbox, and the model gets two tools and no path or database:

| Tool | DMK command | Rules |
|---|---|---|
| `dmk_remember` | `memoryctl.py add-text --create-only` | Shelf `identity`, `library` or `episodes`. DMK checks the title and inserts in one writer transaction: a title already on the shelf, one a concurrent caller has just committed included, is a conflict and that record is left as it was (correct it instead) |
| `dmk_correct` | `memoryctl.py update --record-uid ... --if-revision ...` | By `record_uid` as `dmk_recall` gives it, at the `expected_revision` read. DMK resolves the UID and compares it with the revision under its writer lock, so a record removed meanwhile (whose integer row id another record may get) is a conflict and nothing changes. DMK keeps the earlier revision and refuses Matrix projections |

Both answer with the `record_uid` and revision from DMK's own receipt of the
write, not from a read afterwards. The two commands are DMK's
([daimon-memory-kit#136](https://github.com/AlterMundi/daimon-memory-kit/pull/136),
the release after v3.13.0). On a runtime without them (v3.13.0 and earlier,
v3.10.0 as the entries select today) the server checks `memoryctl.py
add-text --help` and `update --help` first and refuses every write with
`cannot write safely`: nothing reaches DMK. So `dmk_curate` is added to an
entry only after its `dmk` reader runs such a release; the reader's per-harness
binding does not depend on it and can be deployed alone.

Every write carries `source_instance` = the body's label and `source_version` =
`daimonapp-dmk-curate-mcp/1`, whatever the model sends. The label follows the
same invariant as the DMK session harvest: `<being>.<harness>@<host>`
(`compaii.claude@itaca`, daimon-matrix `docs/embodiment-labels.md`). `being`
is the owner labels registry's name (`--labels`, `dm.labels.registry/v1`,
owner-only, outside every repository) for the `being_ref` of the binding of
the pool written; harness and host come from that binding's `body_ref`. The
server reads both at every start, so the label always follows the custody a
`select` set, of this being or another. Nothing on the command line names the
being. The registry is validated by daimon-matrix `labels.validate_registry`'s
rules, mirrored: exactly `schema`, `beings` and `overrides` (`"overrides": {}`
when there are none), valid being refs and names, no shared name. A binding
names a body, not an embodiment ID, so while the registry holds any override no
label is derived (`labels_override_unresolved`). A binding whose being the
registry does not name starts no server, and
`select` refuses it before changing the list (it reads the writer's options
with the writer's own parser). The label is the form CompAII's DMK records
already use for body-attributed experience;
the model may add `subject`, `mode`, `reported_at`, `date_precision`,
`evidence` and `correction_of`, and a correction keeps the record's earlier
provenance. `event_ts` is the time of the fact where the person was, and
`place` (`place`, `country`, `timezone`) says where when it was not at home;
DMK checks it. A runtime before v3.36.0 keeps no place: a write that gives one
is refused and says so, and the others go on. Writes go to the binding's one pool (`--pool NAME` when it has
several: `curate` refuses a binding of several pools without `--pool NAME`),
through DMK's own `memoryctl.py` of the reader's runtime, so its
revisions, history, secret scan and projection guards hold. There is no
delete, link, file import, embedding or maintenance tool. Lexical search
finds a new record at once; its vectors follow the configured embedding
refresh.

`topic_dmk.py curate` adds it beside a reader that `select` has pointed at the
topic's harness, with the reader's DMK environment and interpreter, so a
topic gets reading and curation with its harness's body. `select` run again
later moves the curation server with the reader in the same write (harness,
custody, binding), or, when the pool it writes is not a single pool of the new
binding, changes nothing:

```sh
python3 -I -B scripts/core/topic_dmk.py curate --list $ST/mcp-servers.json \
  --script /srv/development/debian/releases/daimon-core/current/scripts/dmk_curate_mcp.py \
  --labels /home/debian/.local/state/daimon-matrix/labels/registry.json \
  --backup .before-dmk-curation-$(date -u +%Y%m%d)
```

Which harness gets a custody named for a harness body is decided by the
adapter, in Rust (`adapters/kit`, compiled into `daimon-claude-adapter`,
`daimon-codex-adapter` and `daimon-acp-adapter`), not by these scripts.
Copying `topic_dmk.py` or `dmk_curate_mcp.py` into a release does not install
it: an adapter built before this change gives a `dmk` or `dmk_curate` entry to
every harness its `harnesses` list names. Deploying it is building the core
package from this commit (`cargo build --locked --release` of the entry and
the adapters, as for any new-core package) and moving `daimon-core/current` to
it, then restarting the entries.

With it, a harness's own memory folder is no longer the daimon's memory: the
Claude adapter's `auto-memory=off` can be turned on for the entries that have
`dmk_curate`.

A Codex topic runs its commands in Codex's `workspace-write` sandbox (the
adapter's default `sandbox` option), where the pool's directory is read-only.
So `dmk memoryctl.py hybrid-search` (and any `memoryctl.py` command run by the model) fails
there with `unable to open database file`: the pool is in WAL mode, and a
connection, even a `mode=ro` one, must create `library.db-wal` and
`library.db-shm` beside it when no other process has them open; the sandbox
refuses that with `EROFS`. While another process holds them it may read, and
any write still fails. The `dmk` MCP server is not inside that sandbox (Codex
starts it), and neither is `dmk_curate`: `dmk_recall` and `dmk_curate` are the
supported routes for a Codex topic.

**The Matrix body a session signs as** (F11). Where the list has a server of
custody `matrix_chat` for the harness, that custody is the binding of the body.
It is checked at each native start, before each call of a server that signs
(that one, `dmk_curate`, the Matrix foundation) and every five seconds while
the harness runs. While it is not verified the conversation goes on and nothing
goes out signed as that body: at a start those servers are left out, the block
of this body says what the session cannot do and names no label, and the
entry's own publications are refused; in a session that was open each call is
refused with the reason. `body` in `mcp-servers.json` and in the health says
`verified` or `unverified` with its reason, `/status` too. While no harness
runs, the entry asks the adapter every 30 s (`--check-body`, which starts
nothing) until the body is verified; `matrix_body` in the health is what it
knows. One cause of the machine, such as its start, loses the body of every
topic at once, so a loss sends nothing by itself. Once it lasted
`alerts.body_after_seconds` (900; after the start of 27/12/2026 the bodies took
65 s to 7 min 16 s to come back) operations get the alert `matrix_body`, and a
person who writes in the topic from then on is told there, once, in Spanish and
English and without a sound, and once that it is over. A verdict against it
counts once three checks in a row agree. The harness then starts again at rest,
and again once it is verified, with no restart of the entry. Known limit: a
server that Codex's own configuration defines the same is Codex's to run, so in
an open session it is stopped only by that restart. A list without
`matrix_chat` selects no body, and nothing of this applies.

## The entry's units

A topic's entry runs as two user units, `daimon-NAME-relay.service` and
`daimon-NAME.service`, in `work.slice`, written like this (`N`, `PORT`, `THREAD` per topic):

```ini
# ~/.config/systemd/user/daimon-N.service
[Unit]
Description=N on the new core
After=daimon-N-relay.service
ConditionPathExists=%h/.local/state/daimon-N/entry.json

[Service]
Slice=work.slice
WorkingDirectory=%h
ExecStart=/usr/bin/python3 -I /srv/development/debian/releases/daimon-core/current/scripts/topic/start-topic N
Restart=on-failure
RestartSec=2
RestartForceExitStatus=75
SuccessExitStatus=75
KillMode=process

[Install]
WantedBy=default.target
```

```ini
# ~/.config/systemd/user/daimon-N-relay.service
[Unit]
Description=Telegram relay of N: only its own topic
Before=daimon-N.service
ConditionPathExists=%h/.local/state/daimon-N/relay.env

[Service]
Slice=work.slice
EnvironmentFile=%h/.local/state/daimon-N/relay.env
ExecStart=/usr/bin/python3 -I /srv/development/debian/releases/daimon-core/current/scripts/topic/start-topic N relay --token-file TOKEN_FILE --listen 127.0.0.1:PORT --chat CHAT --thread ${THREAD} --journal FLAG --human CHAT --secret-file %h/.local/state/daimon-N/relay.secret --log %h/.local/state/daimon-N/relay.log
Restart=on-failure
RestartSec=2

[Install]
WantedBy=default.target
```

Neither unit sets a memory limit: no `MemoryHigh` and no `MemoryMax` per
topic. The harness and every command of its turns (builds, tests, media
rendering with ffmpeg) run inside the entry unit's cgroup, and a cap there
makes systemd-oomd kill the whole unit under pressure: the entry, the
harness and every turn of the conversation, not only the command that grew.
That is what happened to BrainStorm on 2026-12-20: its unit had
`MemoryHigh=2G`, one ffmpeg render went over it and three turns were cut.
Protecting the host is a separate concern, not a per-topic setting.

## One pointer

`RELEASES/current`, a link beside the releases, names the release that serves every
Topic. Nothing else names one: `entry.json` and the lists of MCP servers write
`{release}`, which each program reads as the directory of its own release (one
that is of none refuses to start), and both units start `start-topic` through the link. There is no list, no
request and no way to leave one Topic on another release.

```sh
R=/srv/development/debian/releases/daimon-core
$R/REL/scripts/topic/daimon-release use REL       # every Topic crosses by itself; the way back is `use` of the one before
$R/current/scripts/topic/daimon-release status    # who runs what, and why one has not crossed
```

`use` also says which sleeping topics of the old engine REL no longer opens and the release before did, by catalog row. It
compares the two catalogs over the last report the opener kept of each topic, and measures none again: a topic with no report
is not in it. It holds nothing.

- **`use`** finds REL whole (`release.sha256`) and accepted (its record, of its
  commit), and REL reads the configuration and a private copy of the store of
  every Topic, the closed ones too (`daimon-entry takes-over`). A Topic is one that
  has served: a model, the files that new ones are made from, is none and needs
  neither secrets nor to run. One that fails changes nothing. Then the link moves, in one step.
- **The crossing.** Work is ended by the release that began it. The entry looks
  at the link at the end of a turn, before the next one and on its ordinary tick
  (`crates/daimon-core/src/engine/crossing.rs`). At rest is what lets a restart
  lose nothing (`restart.rs`), nothing half published, no file half read, and
  the word of the adapter that its harness runs nothing (contract 1.27, `rest`):
  no turn, shell, task or subagent, and no process of theirs below it. While a file is
  being sent it is not asked, and no message waits behind it. Then it takes no more from the queue
  and ends with 75, and its unit starts it again by the link. What came meanwhile is
  in the queue, a person's first; a goal goes on as after any restart. With
  something at work nothing is held: turns and goal go on, and it is asked again.
  A conversation and those it keeps for projects cross together, and turns that overlap would leave no moment with all at rest. So
  one is made: from the first moment a goal begins no step while another of them has a turn, and after 10 minutes nor does a message. The turns that
  run end by themselves, all cross, and the queue goes on. One that a running turn asked something begins all the same, as that turn may wait
  for it. The person whose message waits is told so at once, with what it waits for. After 10 minutes more all goes on here: nothing waits for those
  turns again, and for others only after a pause, of 30 minutes and twice as long each time, up to 8 hours. Work in the background is not waited for.
  What cannot be known is no rest, and is named.
- **`start-topic`**, the first time a Topic gets another release: asks it again whether it
  takes the Topic, now with its entry stopped, and the release that ran last, opened or not, whether it left what the other
  would read wrong (`rollback-check --for N`): it wrote the store, so `use` of the one before in the middle of a try is asked the same; keeps in `STATE/before/RELEASE`
  what the one before wrote (`core/` without `workspace/`, of the last one; the opener removes it a day after the new one opened);
  starts its relay, and becomes the entry. A release has *opened* when the entry
  answers with its configuration loaded and its session has stayed open for 20 seconds, the same adapter all the time;
  it writes that in `STATE/release.json`. Until then an entry or a relay that ends, an adapter that ends twice before it opens or three times
  after, and a session that takes five minutes to open, is one try. A session that is open is never ended by a limit.
- **A login that expired is not of the release.** Claude Code and Codex open a session without one. Antigravity (ACP) refuses with
  a code of its own, and Muse's adapter reads the account first: both say so (`open_failed` with `account`), the release that is tried
  stays, no try is spent, and it has opened once the login is back. A provider that is down holds no opening of
  those; where an adapter gives another reason, it counts as a failure of the release.
- **One that does not open** in three tries goes back by itself to the last
  that opened, with one alert (`release_refused`), and is not tried again until
  `current` is set again. The last that opened goes on at once if it wrote the store last. Otherwise it is asked whether it reads the Topic,
  and the one that wrote the store what it left. If neither can take the Topic it does not attend, with
  the alert, and the same is asked again. `status` and `/v1/health` (`release`) say `did not open`.
- **An answer is yes, no or not known.** Only a whole one is a yes or a no: a program that does not run, that takes over 60 seconds, or that says
  what is none is *not known*. That one could not look (a busy store, a copy that failed) is
  *not known* too. A no is what was read and proved: of `takes-over`, an error with `incompatible: true`; of `rollback-check`, a list of what it left. An error
  without that field, which is all that a release from before it says, is *not known*; that goes when no older one is installed.
  A document of the Topic that is not whole JSON (a list of servers that is cut) proves nothing, and neither does a store that does not decode.
- **Neither ends a Topic for good.** With no release that can take it, or where that is not known, `start-topic` starts nothing, waits and ends with 1; systemd starts
  it again, and it asks the same, without an end: once what was wrong is repaired the Topic opens by itself. After a no it waits ten minutes, and tells it at once
  (`release_refused`). What is not known is asked again after 30 seconds; of a release that is tried it is one of the three tries. After five in a row (7.5 minutes where
  the first question has no answer; 18 at the very most) it is told too (`entry_ends`, which says how to choose another release), and from then on the pause doubles up to
  the same ten minutes. `use` ends the pause. After a pause of ten minutes `current` has its three tries again, as it may be the one that was repaired. The alert stays open until the Topic
  opens, with the first reason; the last one is in `status` and in the log. The person reads one message in the Topic that no release can
  take it, or that it is not known, each once until its entry sees that it opened (`said` in `release.json`), also when that is the release of before; one from before this does not take that away, and
  a second failure of the same kind is not said there again, only alerted. Neither message has the reason, and none says that it is back: it answers what was kept. A message is noted before it is sent: only one that surely was not sent (it made no connection, Telegram's limit, or the
  relay's own `relay: not_sent`) is sent again, and one that may have arrived is never said to have been told, neither there nor in `status` (`silent` in `release.json`).
  A stop is what is written: the person's Stop, which holds every turn also after a start, `close`, and `moves.stay` for a Topic of the old engine. A unit stopped by hand is
  as one that fell: the opener starts it again if it has unfinished work. Nothing here starts one that is closed, nor a Topic that a launcher from before this left stopped
  (`stopped` in `refused`, which nothing writes any more): `status` names that one as down, with its reason. One whose `entry.json` cannot be read has nowhere to say it:
  the alert of what opens the Topics (`topic-opener`) names it. Questions are asked only at a crossing: a release
  is never asked about what it wrote itself, so an ordinary restart asks none.
  The 60 seconds: on a made store of 100 MB and 94,000 records, larger than the largest one that is served (90 MB), with four times more work than
  CPUs on the host, `takes-over` takes 3.5 to 4.8 seconds and `rollback-check` 6.7 to 7.5; the time grows with the store, so one eight times as large still fits.
- **One that keeps ending** after it opened, five starts in an hour, is started again each time, with one alert (`entry_ends`)
  until an hour passes without that.
- **A relay that does not come up** later, in the release that already opened, keeps nothing down: the entry serves without
  it, and after a minute there is one alert (`relay_down`), until it is back.
- **`status`** counts the Topics on another release, those that did not open, those that are down (they do not run or do not
  answer, and nobody closed them), which are also those that no release can take, and says why. Whoever watches the host reads those counts (`--json`).
- **One that has not crossed** after a day has one alert (`release_behind`), with
  what it waits for. It is never forced, and it goes on working.
- **What outlives a crossing**: whatever runs in a session or unit of its own
  (`systemd-run --user`, `tmux`): `KillMode=process` leaves it. A job that a command only put in
  the background is below the harness: it holds the crossing until it ends, and is named.
- **While the person has everything paused** a Topic does not cross to a release that does not read the pause (`STATE` below 2 by
  its own `takes-over`; one that does not say counts as such): it would go on, and its `start-topic` takes a pause for a reason to give a release up for good.
  The entry that serves holds it, as it does when it is not at rest, serves the person meanwhile, and crosses at its first rest after the pause ends.
  `use` succeeds, and says which Topics wait and until when, as `status` and `/v1/health` do. An entry that ends in the pause is started by
  the earlier `start-topic`, which gives its own release up and starts the one before: that entry takes this back in `STATE/release.json`, and holds it as before.
  *Limit:* where the release that serves was itself still being tried and its entry ends, that `start-topic` finds nobody who can take the Topic: it stays
  stopped, with its alert, and neither the end of the pause nor `use` starts it. Once the pause is over, both of these do, in this order, and what
  came meanwhile is answered: `daimon-release use OLD` again, and then `systemctl --user start daimon-N`. `/stop all` is off while such
  a release is installed when the Gateway starts, so only one installed after that can lead here.
- **A release changes what an earlier one would read wrong without an error**:
  it adds one to `STATE` of `rollback.rs`, and says there what blocks the way back. 2: the person's pause of everything (#1831). 3: the conversations kept for projects; one that says 3 reads the pause too. 4: a memory binding that DMK v4 converted (#2022); before `use` of a release that says less, DMK goes back to v3. The bindings are looked for as the adapters do, with `{release}` resolved. One that is not there blocks nothing: it serves no release, this one neither. A list or a binding that is there and is malformed, or has another schema, is refused with its file and the reason. A release that says 3 or more is not asked of the notes. 5: a being with no Telegram (`app_home`). Where this host has one, `daimon-release use` and a crossing want this number of the other release, and one that says less, or says none, is a no whatever else it answers. A Topic with Telegram is asked nothing of 5, and goes back to a release that says 4 as before. 6: what a microphone heard (#2189). A release that says less would take one that waits as any module's message, past its limit, and lose where it was heard. So `rollback-check --for N`, with the entry down, sets aside what waits, in the core (`heard_aside`, with what that release would lose of what it writes again) and in the journal (`journal_aside`), where it does not look; this release puts all of it back, as it was, before it serves. Meanwhile, and until an entry of this release served the conversation once, `daimon-engine-flag heard` writes nothing and says why: the programs may be newer than the entry. What a turn has of it is not set aside: that turn ends here first, named as what holds the Topic, and then it crosses by itself; `daimon-release close-projects TOPIC "REASON"` closes one that does not end. A request made on something heard would lose where it was heard in such a release, which would ask others without saying it. Two brakes keep that from happening. **What comes in** (`journal_heard` of `crates/daimon-engine-flag/src/heard.rs`, the one way in): nothing heard is taken while one that may come to have it would lose that, also later, as a release with 6 and without these brakes does when it goes back. Each program says it of itself (`heard` of its `takes-over`; no number), and those asked, every time, are (`installed.rs`) each release in the folder of the releases, since whatever opens a Topic, by `current` or as the one that it opened with last, is one of them; and the program that serves each conversation of the new core now (who holds its writer's lock), which may be of one that is gone. A folder with no `bin/daimon-entry` does not count, and is named on stderr; any other counts, whole or not, since `start-topic` looks at no more to go back to the one that opened. So the refusal names the releases that are to be retired, and it ends when they are, and when each conversation crossed. `daimon-release retire REL` takes one out: not the one of `current`, nor one that a process runs or a file of a Topic or a unit names. A Topic that sleeps may have it as the last one that ran there, and it is who says what it left when the Topic crosses; so while some record (`release.json`) names it, its `daimon-entry` alone stays beside the folder (`RELEASES-retired/REL/bin`), where it is asked that, and nobody starts a Topic with it nor counts it as installed. It is deleted with the next one that is retired, once no record names it. One and the same look at all of it (`inventory` of `releases.py`) says what may be retired and what may be deleted, and it is whole or none: with a folder, a file or a process that may matter and could not be looked at, nothing is retired nor deleted. It is made again with the program out of the way, which is put back if that fails. A release that a Topic needs and whose program is nowhere is not retired either. A conversation that nobody serves holds nothing, nor does one of the old engine. It is looked at and written with `use.lock`, which `daimon-release use` has for itself; and what cannot be looked at refuses. **What goes back**: `rollback-check` refuses a release that says less than 6 while a request made on something heard is open, of any conversation of the host, also one that its entry does not have yet, and names it; `daimon-release use` and `start-topic` (`gone` of `releases.py`) refuse so each release that does not say `heard`, and `start-topic` goes back to none that is not installed: the Topic stays closed, and says it as when no release can take it. The entry that serves waits for that, as for the work of projects, and then crosses. It ends by itself, or `close-projects` in the Topic of whoever asked, or of whoever was asked, closes it. And a request on something heard is not written for a conversation that went back in between: whoever asks is told. A request that goes through the old engine (to a conversation that it owns) says nowhere where it was heard, in any release. Another kind of payload that earlier releases would take as something else is one more row of `SINCE` (`crates/daimon-engine-flag/src/aside.rs`). `tests/core_routes/heard_crossing.py`, with each release's own launcher, and `heard_brakes.py`.
- **A new setting that the release before would refuse does not go in `entry.json`** while one can go back to that release: it has a file of its own
  beside it, which that release never looks at, as `projects.json`. What a way back needs besides, the new release does when it leaves, at rest.
- **A Topic whose files name a release** follows none. Before `use` moves `current`, a unit that names `current` itself while its `entry.json` names a release
  is made to name that one, so a restart runs what ran. They are put back only where `current` is proven to be what it was, under the lock of `use`:
  ended or failing after the switch, or with a `current` that cannot be read, they stay, and it says which of these it is.
- **A stop from outside** (`deploy-topic.sh --close`, `--halt`), which asks nothing of the entry that an earlier release does not have: after the readings
  of the gate every process of its cgroup is stopped (SIGSTOP), its store, its processes and its transcripts are read once more, and it is ended without running again, or they all go on.
  The processes and never the cgroup: systemd starts what it starts of a unit inside it and waits for that, so a frozen one hangs the manager of all.
  A turn, a send or a continuation that began before is seen in the store, which the entry writes first; after it none can begin. The
  relay is stopped last. A unit of its own does it (`closing-daimon-N`) and is the only one that lets go what it stopped, however it ends; nobody starts
  the entry before that unit is down. What a stop owes is in `STATE/stopping` until it is
  settled: the processes that it stopped, by PID and start, which alone are let go; and `restart`, from before anything that can keep the entry down until
  the act is complete or it is seen to run with nothing held and not told to end. Only the act that takes the entry down owes it: a state that cannot be
  read, or one that is off, is owed no start. No act says that it is done while that file is there. If the end is not seen or left something
  (exit 5), or who asked did not live, the next tick of `open_topic.py` settles it (`--again`), also for a Topic set up by hand; one that owes no start is
  never started. `scripts/topic/stop_matrix_test.py` breaks each act at each command that it runs (`--all`, over an hour; CI runs each command of each act
  once). No other thing stops an entry: a main process of 0
  is not a stop, as it is so between two starts too. Down is inactive or failed with no job in the queue (`releases.py`, `state`). For one between two
  starts the next one is held by a condition in the runtime directory, for 60 s at most: it comes down, or it runs and is looked at like any other, or it is
  left as it was. The harness rule stands in both readings: for Claude and Codex
  a final message and 120 s of quiet. Of Antigravity it knows less than that harness says to its adapter in a later crossing: its turn by the
  adapter's journal, and the rest by its processes and 120 s with nothing written in its store.

Journeys `tests/core_journeys/j_one_update.py` and `tests/core_routes/one_update.py`; each adapter's word,
`tests/core_routes/rest_checks.py`; the stop from outside, on a real systemd, `scripts/topic/quiet_stop_test.py`.

| Harness | What it does not tell |
|---|---|
| Claude | A job left by a foreground shell (`nohup`, `setsid`): it is seen as a process, by its program's name only. A timer holds no crossing: those of `CronCreate` come back with the session, by Claude itself; a wake-up (`ScheduleWakeup`) ends with the process, as at any restart, and the next prompt says which (`session_crons` of its Stop hook, seen in 2.1.354). Nothing wakes the Topic for that |
| Codex | A process that left its tree (`setsid`): not seen; it outlives the crossing |
| Antigravity (SDK) | A daemon that it left: seen as a process. The commands, tasks and subagents that it waits for are told |
| Muse | What it runs is told by its session (`quiescent`), not which work it is |
| Goose, Antigravity (ACP) | Only the prompt and the tools of a turn; the rest is seen as processes |

## A topic that opens by itself (#1778)

A topic born on the new core needs an entry. `scripts/topic/open_topic.py tick`,
run by a timer, opens the entry of one that something waits for. No model runs
for it, nothing stays awake, and there is no new store. What waits is in the flag
store already: the journal (`daimon-engine-flag STORE waiting`) and the requests
that conversations of the new core asked each other; a request of the old engine
waits in the Gateway's store until the topic's door takes it. The entry takes
all of that before its harness has it, so each opening has a record of its own,
`opening.json` in the topic's directory, written before the first step. A tick
goes on with every one that is not settled: one that was cut by a restart, one
whose entry took the message and was stopped, one that opened and whose harness
took nothing yet. Only when the harness has what came is it served.

**Off by default**, with two halves that are switched on together:

- `~/.config/daimon-core/open-topic.json` (its keys: `open_topic.py --help`),
  and the timer below. The harness of its `model` is the one that new topics
  get: it has to be the Gateway's `[interaction] new_topic_harness`. While it is
  another, new topics open all the same, on the harness of `model`, and the
  owner's alert says so until both agree; the tick ends well, and what a tick
  could not do is said before it in the same alert. Each tick says in the flag
  store that it works, and that holds for an hour. Only then does an entry register the name of a topic that
  it creates; otherwise a request to it is declined at once, as always;
- the Gateway's `[engine_flag] new_topic_door`, a path with `{thread}`
  (`HOME/.local/state/daimon-t{thread}/door/door.sock`). With it, a request to a
  topic born on the new core waits for its door, and the sender is told so. A
  topic the paired human opens in the interaction chat goes on being the old
  engine's: it is the new core's, before its first message, only while the ticks
  work and the acceptance report of its class (a common topic of its harness) is
  valid, unless the configuration names that topic. It is never born with less
  than it would have today. The ticks make that report twice a day
  (`topic_acceptance.py --for common`, on a topic number that does not exist);
  while the release does not show all that such a topic uses, it is refused and
  the topic is the old engine's (`daimon-open-topic/common.verdict` says why).
  What the person does in any topic counts as its use: a command they gave, the
  app. Without it, all of this is as before: a topic the human
  opens is the old engine's, and one born on the new core that `doors` does not
  name is not among those a session of the old engine can ask.

```ini
# ~/.config/systemd/user/daimon-open-topic.service
[Service]
Type=oneshot
ExecStart=/usr/bin/python3 -B RELEASES/current/scripts/topic/open_topic.py tick
TimeoutStartSec=55min

# ~/.config/systemd/user/daimon-open-topic.timer
[Timer]
OnBootSec=1min
OnUnitInactiveSec=10s
AccuracySec=1s

[Install]
WantedBy=timers.target
```

Whether it is on, with each half, is in every entry's `/v1/health`
(`new_topic_door`) and in `daimon-engine-flag STORE new-topics`: what the running
Gateway said as it started and whether the opener worked in the last hour, not
what a file says. The gate of a birth reads the same.

Before it is switched on, `open_topic.py check` runs the real report for a common
topic with the model's settings and opens nothing. A setting that it names would refuse
every birth: give it to the model first. (A Home publisher is none of them: a
new topic never had one, and its session is told that it has none.) That the
switch itself, `new_topic_door`, is still off is named too, and is expected
then: the first tick makes the report again. Right after it is switched on, run
the scenario of the class live: a daimon creates a topic and gives it work. The Gateway names its own store to that
gate as it starts with `new_topic_door`, so it is started before the timer.

To switch it off, first settle what waits (`open_topic.py status`): open it, or
answer who asked. Then stop the timer, and take `new_topic_door` away an hour
later. For that hour entries still register the names of the topics that they
create, and a request by name to one with no entry waits, with its sender told; one
named before and never opened goes on waiting until its entry is set up by hand.
The topics that are open go on, and cross and move like any other.

| | |
|---|---|
| Its files | Those of a `model` topic, with its own name, thread, ports and secrets, and naming no release (*One pointer*). What the model has beside its own files, the HOME with an account's login for example, is one for all of them: it keeps its path, so the model's directory stays while they are there, and no release of the model touches it (a crossing copies only what is in `core/`). The other harnesses of the model (`adapters`) are left out: such a topic cannot be switched to them. One that still names what is the model's is not started |
| Its gate | Before it starts it passes the acceptance of a birth (`scripts/topic_acceptance.py --for birth`, judged by `daimon-engine-flag STORE birth`); the report and the verdict stay in its directory (`acceptance.json`, `acceptance.verdict`). It refuses as a move does for another commit or catalog, a run that is not whole, a report older than a day or a setting that a row it uses needs. A row not shown yet does not refuse: a topic that a daimon creates is born here today, set up by hand, with the same rows open. A birth is what the flag store says was the new core's since its creation and never moved, and what the old engine never served (its turns there, and the messages it took: the command reads them itself, in the store that the Gateway named). One that moved, or a dormant one, is refused: it moves, with the report of a move |
| What it lacks | Only a topic that this opened is told (`opened_by_itself` in its `entry.json`); for one set up by hand nothing changes. At each start its entry reads from the catalog of its own release the rows not shown yet that a topic of its harness may use; nothing is kept per topic, so the list shrinks by itself with each release. The harness is told them after the standing identity, one line each, and `/v1/health` has them whole (`open_at_birth`) |
| Its start | `scripts/topic/deploy-topic.sh --open tTHREAD` installs its files, starts it and checks that it stays open, on the release of `current`, whatever the other Topics still run |
| One act at a time | `deploy-topic.sh` holds the topic's lock (`switch.lock` in its directory) in an opening and a stop; the tick leaves a topic whose lock is held. A crossing takes no lock: one unit runs one entry |
| Bounds | What the machine has, measured at each opening, and no fixed number of Topics: one opens if 10 GB of memory and 55 GB of disk stay free after it (`memory_gb`, `disk_gb`). It is taken to need 2 GB (`topic_gb`), and each that runs and uses less has the rest of that kept for it; one with a heavy job has nothing more kept, since what it holds is not available already. Its disk is taken to be that of the largest `core/` without its `workspace/`, which no crossing copies. When there is no room, the topics that could move lose their leave: `daimon-open-topic/moves/leave.json` keeps the last times, with why (`no_room`). One that opened and stopped more than 3 times in a day is not opened again by itself |
| When one does not let it open | The person reads one sentence in the topic, with which bound it is, and there is one alert. Every tick tries again |
| When it does not open | A second try, whatever is left in the queue. Then one sentence, one alert and no third: `open_topic.py retry tTHREAD`, by hand, which makes its files from the model again if it never opened. Nothing it was sent is lost, and no unit of it is left |
| When it opens and does not answer | After 10 minutes in which the harness did not take what came, one sentence and one alert. It goes on running |
| Its alert | One for each topic, which says how it is now and whether the person could be told, and closes when the harness took what came. The sentences count in the bot's shared budget, wait for its limits, and are tried three times at most when Telegram refuses them |
| When the opener itself breaks | One topic that breaks holds no other. A tick that could not do all of its work raises one alert, which closes with the first that does |
| Clean-up | One it opened, not used for 14 days, with no active goal and nothing waiting, is stopped (`--close`, only while idle: what comes at that moment goes on). Its state and units stay, and the next message opens it again |
| Its release then | The one of `current`, if it can take its state; otherwise the last one that opened there (*One pointer*) |

`open_topic.py status` says what it opened, what runs and what waits, in counts.
The release
carries the files that `scripts/topic/release-files.txt` names, with the
acceptance record of its commit (`v1-acceptance-record.json`): there is no
repository there to ask. Journey `tests/core_journeys/j_topic_open.py`.

## A topic of the old engine that moves by itself (#1778)

With `moves` in `open-topic.json`, and `new_topic_door` on, a topic that the old
engine serves moves to the new core at its next message. Off by default: without
`moves` nothing is measured, and no topic moves. Before it is turned on,
`scripts/topic/move_dry.py` says which topics would move with a release to come, what
the others lack, and which ones have a goal at work that their next message would take
off. It changes nothing and judges no class in the live flag store. `scripts/topic/move_topic.py`
names what `moves` takes; its two lists, `allow` and `stay`, have to be written
also when they are empty. The Gateway's `[engine_flag] topics` has to name the
topic, or `*`.

With `old_engine_off` the topics that did not move sleep, and open the same way.
What the person writes there (in Telegram or, by the topic's name, in the app; words, a
file, a voice or a command, never a rename, an icon or a pressed button) waits in the
journal, and the Gateway begins the move from there as soon as the topic has leave.
They read once that it is being opened. Nobody else would answer the others, so the next topic opens as soon as the turn of the
last one is at work, also while it waits for its quota; memory and disk limit how many.
One that has leave and does not come to rest in the old engine holds back no other. Whoever
waits longer than a minute and a half reads once that others open first. A move that fails
leaves the topic as it was and the message in the journal; the person reads in the topic
that it could not be opened, why in plain words, and that the message is kept; `moves.repairs`
gets a turn. It is tried again by itself after each of `moves.retries`, at the
person's next message, and when its class is given `class-go`. One that the gate refuses
says the same, and is measured again at the next message or after half an hour; one that
is moved by hand says that writing again does not open it. A Stop leaves it asleep: `/resume` opens it and what waited is
answered; another message is kept, with a sentence that it is answered after `/resume`. A
commission of another topic of ours that runs on the core opens it too, the same way and
with the same limits; who writes there goes before it. The one opened says in one line who
asked, and the commission crosses once, when it is open; it waits through a restart of the
Gateway. A Stop to a topic that sleeps keeps it closed to commissions until `/resume`, also
when nothing waited there. One that ended, expired or was
withdrawn before that opens nothing, and so do a request with no commission number (those of
the old engine), a rename, a heartbeat and an alert. What began a move is kept with it, and
what comes later does not change it: if it was commissions, and all of them are withdrawn
before the flip, the move ends there, nobody is told, and what came since begins another.
Withdrawn after the flip, it is no failure of the class. A topic in which no turn ever ran has no
name to be asked by: that commission is refused at once, and whoever asked reads it. When it cannot be opened, the one who
asked reads why, and its commission is `blocked` with that; the topic itself reads nothing.
One that never ran a turn opens with its history and on the
harness that the Gateway has for it, or, where no topic is named as the model of that one, on the one of new topics.
That no turn left a native session is something else: one can fail before it has it, or never begin. Such a topic opens too, on
what the Gateway has for its next turn, but only where a topic is named as the model of that harness, and else it stays and
says so. Its seed names `handover-ID.previous.md`, what the Gateway keeps of those turns word for word. If whoever moves the topics does not run, the message waits and
the Gateway says so, as without `moves`. If it stops with messages already waiting (no look
in twenty minutes), the Gateway says it once in each of those topics and raises one alert
(`[goal_recovery.alerts]`), which ends when it looks again.

A topic opens on the harness that the Gateway would use for its next turn, whatever its last
one ran on. The Gateway says which, and with which model and effort: `telecodex continuity next`
decides it with the functions of its turns (`next_harness_on` in `src/store/new_topic_harness.rs`,
which `app::routing::portable_topic` uses; `next_turn_on`; `CodexRunner::next_model`): the general by
`general_harness`; the worker the topic was created with; the harness of its configured target; the one
recorded when it was first seen; else Codex. Where the last turn ran on the same one, the
file with all that its last session was given and answered (below) is written too and its seed names it. That is read in a process
of its own with 30 s for all of it; one that is not there, does not read back whole, has copies that differ or takes longer does not
hold the move, and the seed says that it was not found. The goal of a Claude session is read apart and before, and that still holds the
move when its transcript is not there or its copies differ. An answer that the harness gave by itself, when a task in the background
ended, is of no turn of the Gateway: so the seed quotes the last complete answers of the transcript (6 at most, 12 KiB), on the same harness and
on another, without a word on which of them the Gateway has. Where the last turn ran on another one, its settings (`moves.models`), its servers and the roots of its transcripts in
the memory are of the new one, with the model and effort that the Gateway has there, and its
history crosses: its seed has the last turns, as in any move, what was prepared for the change if a
continuity seed waits, and the path of `handover-ID.previous.md`, all that its last session was given and
answered, word for word (`scripts/core_native_transcript.py`, as when an entry changes its harness). It
does not move, and says why, when that last session is not of Codex or Claude, its transcript is not in
`moves.transcripts` or does not read back whole, the model or effort of its worker cannot be read, a model was chosen for some turns only
(`/model keep` or `/model return`), or no topic of that harness is named in `moves.models`.
Of several copies of a session (one in each account or directory it went through) the one that has
the others whole is read, for the goal and for the history, whatever their dates; where none has, the topic
does not move. Copies in several directories of one root need the `--transcript` of `goal-read.py`, in the release of the Gateway; one from
before it refuses them. **A single copy that ends between two records cannot be told from a whole one**: a line that is cut is seen,
lines that are not there are not. So where a history crosses, the verdict has the time and the kind (`message` or `answer`) of the last exchange of the
transcript beside the times of the last completed turn that the Gateway has for that session (`last_exchange`, also in `move_dry.py`). It
decides nothing, because the Gateway's rows are no proof of what ran there: it has completed ones, under the name of the session, for
answers of the new core, which never were in the transcript, and others that it noted after they ran. Whoever tries the move first
looks at it by hand: where the Gateway's last completed turn began after the last exchange, its answer has to be found in the
transcript before that topic moves. A history with messages and no answer crosses with `handover-ID.turns.md`, what the Gateway kept of all its turns,
unless the Gateway has a completed turn of that session. The last answer that the Gateway has can be with none of its turns (it is kept
before it is delivered): then it always crosses, alone in `handover-ID.answer.md`, whatever the transcript has or lacks. The seed says where it is, that it may
be the same one that is in the history, and that whether its person received it is not known.
A model or effort that the Gateway does not set is not set in the entry either: it is the
harness's default, not the one of the model topic. A Gateway from before
`continuity next` cannot say it: no topic moves until it is updated.

What belongs to the release of the Gateway (`adapters/claude/goal-read.py`) is looked for beside its program:
`gateway_program`, or without it the process that runs with this gateway.toml, wherever that file is.

Each tick measures one topic of the old engine, last used first: its own
acceptance report, which has to be of a class that is accepted, or be given to it
by hand (`own`); its goals; and what the old engine has not finished in it.
`open_topic.py moves` lists them, with why one does not move. The ones that could move
have leave for ten minutes, given again while the opener works and the machine
has room. A turn in the topic ends its leave until it is measured again.
A topic with a turn at work or waiting is refused at once, before its report, and
measured as soon as that turn ends; the others keep their leave meanwhile. One
refused for something else under way (a message that waits, a process, a store
that is busy; not a step that ran out of time) is measured again after 15 seconds, then twice as long
each time, up to half an hour. Any other measure holds twelve hours or until its next turn.

| Step | Who | If it fails or is cut |
|---|---|---|
| Leave | the opener (`daimon-engine-flag may-move`) | no leave, no move: the old engine serves it |
| The message comes, of the paired person and of nobody else | the Gateway: it begins the handover only if nothing of the topic runs, and keeps the message in the journal. Leave ends for every other topic | no handover: the old engine takes the message |
| Files, the door (the one that the Gateway will use, also when `[engine_flag] doors` names it by hand, is the one that the entry opens; refused already when it is measured), report against its class (`accepted`), rest | the opener | the handover is aborted |
| What the old engine never finished for it is closed, reversibly (below) | `scripts/continuity_close.py close --crossing`, of the release | aborted, and all of it is opened again as it was |
| It is enrolled in the memory (`mem-moved-harvest`) and the kit asked | the opener | aborted, and the enrolment is taken out |
| Goals: their text in the seed first, then cleared by their own route and read again | `telecodex continuity goal-clear`, only within the handover | aborted, and the goals are put back as they were (below). A Claude session with a goal does not get this far: only a turn clears it, and it stays in the list |
| Export, `positioned`, held entry | the opener, `deploy-topic.sh --open` | aborted; its units, `core/` and files are taken away |
| Import, verify, flip, release | the entry | aborted before the flip. The flip is one write of the flag store |
| After the flip | `open_topic.py`, as for any topic it opens | the new core has the message: tried again, then the person and an alert are told |

A move has five minutes from when the opener takes it, and three until then; after
them the store itself ends it and the old engine takes the message. So whoever
stops, one engine answers it, once. Thirty seconds after the message, a move that goes
on says once in the topic that the message is kept and answered when it ends
(`human_request_language`); the bot says it, not the core, so it is no answer. When it stays, one sentence says so in the
topic, and it is not tried again for a day, or until the next release. A Stop ends a move and says nothing of it.

A move that ends without the flip puts its goals back by the same routes and reads them
again (`telecodex continuity goal-restore`): the same text in the same state, a paused one
paused. Only if nobody took the goal in hand since, no Stop holds the topic and it is still the old
engine's; after a Stop of the person it is off. One that cannot be put back so is off, and
its text is told in the topic. A Codex goal begins its count of use again; one with a token
budget partly spent would have all of it again, so it is not put back.

A goal that an earlier session of the topic left with no end (Codex keeps it beside its transcripts, Claude in the transcript) runs nowhere: it holds
nothing, and the move takes nothing off. It is told apart from the one that was taken off, as what is not set and was not running: in the seed, in the
list, the dry run and the report of the sweep, and once to the person, in the same notice of the core. They have thirty seconds to be read; one that could not be is
said in the seed, with why.

Each move is a scenario of its class, on the topic itself: the message that moved it has
one answer, published. Until then no other topic gets leave, so there is one at a time. An
answer of a completed turn whose delivery is not confirmed holds no class either, and is not
passed: `list` says *answered, delivery not confirmed*, for its person may not have seen it. A
Stop of the person after the flip is no failure and no proof: no alert, and the next move of
the class is its scenario. If it has no answer in ten minutes with no turn at work, or its entry does not
start twice, `class-stop` holds its class; the other classes go on. The person
reads that the message is kept, and when the entry comes back (`open_topic.py retry`) it is
answered, once.

An alert in a list wakes nobody, so whoever repairs gets a turn too: `moves.repairs`
names a topic of the new core, and `daimon-engine-flag alert` puts there, once, what failed and
where to look. It has to be of the new core for any topic to get leave. That topic, and nobody
else, gives `class-go`, after it read the cause and repaired it. Nothing gives it by itself.

Nothing of the topic outside its turns is touched: its files, a unit or a program it
left running.

What the old engine never finished for a topic does not hold it back, and is lost to nobody.
Its class is the state the old engine kept, never a guess:

| In the old engine | What becomes of it |
|---|---|
| Never started, and nobody waits for it | closed there, readable, not run. The person's own words, also a voice that a Stop held, are told to them once, in one message, a line each: the date in Córdoba and how they begin, or how long the sound is; old, not run. The whole text on request; nothing is taken up by itself. The answers the topic asked for and never read go to its daimon, whole and attributed, in `handover/ID.left.txt`, which its seed names |
| A delivery of the Gateway to the conversation (`general_deliveries`) that no native session ever had | its own notices (`heartbeat_attention`, `topic_failure_alert`, `standing_identity_alert`) are closed: what they tell is watched where it is. The return of a session is closed too, and goes to its daimon as an old answer, once, with its date and the conversation that sent it. One of any other kind may carry words of a person, and what somebody wrote or said in DaimonApp (`conversation_inputs`) is theirs: the person reads how it begins, its daimon has all of it. `left.deliveries` in `move.json` and in the dry run counts them by kind |
| Never started, and another conversation waits for it | it crosses once, under its own obligation (`cross_moved`, `src/app/routing.rs`): one at a time in each topic, with who asked it and when, and "check first whether it is still needed". "No longer needed, because ..." is an answer, and closes it. The next one goes when the new core gave its word on this one, or after six hours without any (the Gateway logs it, and that one stays open). The answer goes back through the ledger to its asker, in either engine |
| It started, and how it ended is not known; also with a partial or unconfirmed result | it is not repeated. It travels as history, and whoever asked is told that it was cut and that it is not known whether it was done: one message for all that one conversation had asked of that topic, the last one first |
| Asked by the topic of itself, started or not | it never crosses. The topic is told once, with the ones that were cut, which had not started; the person reads in it what it answers |
| A turn at work, or a step of a workflow that still runs | the topic waits: it does not move |

What crosses is of its session, never the person's word: it does not lift the brake of the
accounts. The message that moved the topic is answered first; what it left is told after that
answer. The goal that a move takes off is told by the core itself, in the topic, at the first turn
that it has there, whoever opens it: a fixed text with the goal word for word, once, under the id of
the move (`crates/daimon-entry/src/moved.rs`; the text comes in `handover-ID.taken-off.txt`). If
an opener of an earlier release ended the move, that one tells it and the core does not: `cleared`
in `move.json`, in the write that ends the move, says which, and until then the core waits. That
it was told is what its delivery says, and in the app that it was shown; no answer of the model is
read to know it. The Gateway has to be one that hands these over (`prepare-r2` says
`crosses`): with an older one no topic moves.

**Claude sessions whose transcript is lost.** Their servers are read from the logs that Claude
keeps of each one, and it deletes those after some weeks. `moves.mcp_logs` lists the directories
with a copy of them (`tar` keeps the time of each file, which is needed); without one that goes
back to the session's first turn, the topic does not move.

**Voices that the old store lost.** What a topic already lacked before it moves does not stop
it, and what it lacks now and did not then does. `moves.media_archive` is the directory where the
media retention keeps, by digest, the clips that left the store; `moves.missing` is the exact list
of the ones that nobody has, by digest and with its date, as `move_dry.py --missing LIST` measured
it. Each one travels with that said in its place, so that nobody reads it later as a new loss, and
the person reads it once with the rest: its date, and that neither sound nor words are left. One
whose words were never written down keeps its sound in `handover/ID.left-voices`; one that has its
words but no copy of its sound is named apart. The new core lets no voice note go that nobody wrote
down (`Core::attached`).

**The first ones.** With `moves.only`, no topic outside that list moves, whatever the others say. With `old_engine_off`, one that never
had a turn in the old engine is no move and is not held by that list: a person who opens a topic
while the class of new topics is not accepted would have nobody to answer there.

**The sweep of the ones that sleep.** With `old_engine_off`, `open_topic.py sweep start` moves every topic that sleeps with nobody
writing, by the same steps, so that nothing is left in the old engine (`scripts/topic/sweep.py`). Off until an operator starts it. It starts no turn and says
nothing to a person: each one ends moved, with its entry closed until something comes to it, or stays as text with a reason of a short list (`TEXT`); until then
it is not done, with why (`WAITS`), and the sweep is not over. Whoever waits for an opening goes first, and a message that comes during a move opens that topic like
any other. A move that fails leaves it as it was, stops its class for the sweep (not for messages) and is in the report: nobody is woken, and `sweep start` again goes on. The general and
the arbiters never move here: each needs its name in `moves.allow` or in `moves.text`. `start` refuses with no room in the machine, and with less pairs of ports that an entry could take now than
one for each and twenty more; before it closes anything of a topic, the sweep looks again.

What others asked of one before the sweep began never runs. If one of our topics asked it and it was not carried out, it is closed in both stores as
`declined`, with one reason and nobody told; if it was done and whoever asked has the answer, it is only closed. One that another being asked, or of which it is not known how it ended
or whether its asker still waits, is not touched and holds its topic; a reminder (`c1~2`) is of its commission, and holds, closes and counts with it. The words of each are written down before it
is closed, as `intended`. It is `closed` once both stores say so, and only then it is in the seed, the counts and the report; what a cut left closed on one side is ended by the next look.
What the topic had asked and nobody told it goes in its seed, except what it took back before: that is decided in the write that begins the move (`begin_asleep`), and its receipt is written with the
flip, so a move that does not happen leaves it as it was. Their words with no answer are in a marked block of its seed, and in the report: answering them is for the daimon, and
nobody looks at what it said.
`sweep status` gives counts and no names. `sweep report` writes all of it in a file of the owner: the topics by reason, what each person is owed, the closed commissions, and the ones
that somebody has to answer.

One that its person stopped keeps that Stop, given in the old engine or waiting in its journal, and what waits there moves with it: with that its entry stays up. That it is silent until `/resume` is no failure of its class. What
only the entry of a move that begins like this reads is in `handover-ID.asleep.json`, beside the bundle, and not in `entry.json`, which outlives the move and which an earlier release has to read.

One of `moves.stay` moves closed, held as by a Stop (`StopRecord`): what its person writes is kept, and they read that it is closed until they send `/resume`. `asleep` of `sueno.json`
has every one that the sweep moved, with the moment (epoch seconds) just before its first turn there could begin, written before its entry starts, in one write
with that entry in `watch.entries`. One that is there sleeps until it had a turn since then: `started_at` not before the moment, neither `preparing` nor `withdrawn`, whatever opened it. The kit reads that in its
core each time, and nothing else says it: an opener of an earlier release may enrol one that sleeps, with no effect. The mover enrols it by the same fact, at every tick, so a cut leaves nothing undone; its key and its
moment stay. A move that is undone leaves no key. `sweep start` refuses unless the kit that is installed answers `"asleep": "woke-by-turn/v1"` to `sueno_watch.py rules`. Limit: one that wakes while
an opener that does not know who sleeps serves is asked once a release that does is back, or by the recovery.

**One that never moves.** Its owner says so in one of two places, and with `old_engine_off` its person is told the truth there:

```toml
[engine_flag.goes_on]          # of the Gateway's gateway.toml
"CHAT:OLD" = "CHAT:NEW"        # nobody can move OLD. NEW is a note for whoever reads this file: nothing else reads it
```

or in `moves.text` (`CHAT:THREAD` and the reason). `goes_on` is written there alone: the Gateway and the mover both read it, and it needs
nothing in `text`. The mover says to the store on each tick which ones stay (`daimon-engine-flag STORE stays KEY...`), and the Gateway reads that. What a person sends to one
of them, in Telegram or in the app, is answered by the Gateway: nobody answers there any more, what they wrote is kept and will not be answered, what was said there can still be
read, and to go on in another of their conversations. No conversation is named, to them or to who commissions something there. Each message has its own notice, and a Stop its own
answer: the notice's id is that of the message, whoever says it and whenever.

In Telegram only the pass of the Gateway says it, one at a time, some four times a second: whoever receives a message only journals it. Told is what Telegram took. What it refuses waits as long as
Telegram said (30 seconds where it did not say) and is offered again, three times in all. Then it stays in the journal until the Gateway starts again, and whoever operates sees it: in
the Gateway's log, in `daimon-engine-flag STORE held HUMAN`, and as a trouble of the mover, with its alert, once what the person wrote waited half an hour. What never left for Telegram (no network) is offered
again every 30 seconds and is not counted.

Once they were told, what they sent (words, files, commands, a pressed button, a Stop) leaves the journal in one step, for the table `told`: the row, the
place where the notice was shown and the moment it was closed, which only says when to forget it. What was written in Telegram and is told with Telegram switched off is shown in the
app's general, and recorded there. No engine takes it, also with the old engine on again or if the conversation moves after all; and an earlier release reads the journal alone, so it never gets it,
whatever waits before it. One that cannot be told holds no other. *Limit:* if the process dies between Telegram taking the notice and our record of it, or Telegram's answer is lost on the way,
the notice can appear twice in Telegram, which does not know its id. In the app it does not. It never closes anything in silence. The same thing sent again by Telegram or the app is the same one for 30 days after it was closed.
Then the row is forgotten. Its words are not: they stay in the chat and in the Gateway's own store, which nothing here deletes (`incoming_updates` for Telegram, `interaction_sources`
for what the app sends to a Topic). *Limit:* an earlier release does not know what is in `told`. After going back to one, the same thing sent again enters as new, as it does
with a row that `compact` deleted.

Nobody is woken for it. Who commissions something to one reads that nobody answers there, and it is `blocked`. With the old engine on, one whose earlier session is not there says once
that it is not certain that it can go on, instead of a promise, and what was written is still tried.
The general is never one of these.
`moves.stay` is another thing: somebody moves that one by hand, or the sweep does, closed, and what is written there waits for it. A Gateway from before this
does not start with `goes_on` in its configuration: take it out before going back to one.

**One opened while the new core takes none.** With `old_engine_off` and `new_topic_door`, a topic that a person opens while the
report of its class is not valid, or while nobody opens entries, is held as one that sleeps: what they write waits in the journal,
they are told, and there is an alert. Once they wrote there it can be asked by its name, and a commission waits with the rest, through a restart of
the Gateway too.
With `moves` it opens as above. Without it, the person reads once that it could not be opened yet, the Gateway's alert is open
while anything waits that no Stop holds (`[alerts]`, looked at each `interval_seconds`), and as soon as the core takes new topics the
Gateway gives it this one with all that waits (`FlagStore::assign_held`): it is a birth like any other, with its gate. What a Stop
holds stays until `/resume`; one of which the old engine had anything, or whose move ever began, only moves.

Only words, a file or a voice of the person begin a move: a rename, an icon or a pin do not, and
none begins while a voice is still being written down. Switching `moves` off with one half way
undoes it whole: each move keeps the settings it began with.

The general and the arbiters move only when `allow` names them. There is no way back after the
flip. Journey `tests/core_journeys/j_topic_moves.py`.

## The Claude account pool (#1628)

With two options of the adapter, a conversation runs on our pool of Claude
seats instead of one fixed seat:

```
--option account-pool=POOL_FILE
--option account-pool-broker=RELEASE/adapters/claude/account-pool.py
```

`POOL_FILE` is the one the old engine's owner profile names in
`accountPoolFile`. The rules are those of
[claude-credential-pool](claude-credential-pool.md), because the code is: the
adapter (`adapters/claude-contract/src/pool.rs`, `seat.py`) runs the serving
release's own broker. The core knows nothing of seats: it sees a served turn,
or today's quota refusal with its reset.

- **At each turn boundary** (before each turn, and at a goal's
  continuation) the adapter asks for the session's seat. It is the session's
  pin in the pool, so it is the same after a restart. If it is limited,
  expired or logged out, the broker moves the session: it copies the history,
  checks it, moves the pin, and Claude resumes the same native session there.
  A Claude at rest ends before the copy: it writes lines of its own to its
  history until then (`last-prompt`, `mode`, `cost-state`), and with those the
  copy it leaves would be no beginning of the history that goes on. The broker
  replaces such a one only after ten minutes with nobody writing it.
- **Early moves.** With `"proactiveMoves": true` in the pool file, a session
  also moves once its seat passes the broker's threshold (80 % used, or more
  with a fast burn, at most 90 %) and another verified seat has at least 15
  points more headroom; not again within 15 minutes. Without it, or with no
  such seat, the session stays while its seat has quota.
- **An early move waits for live work.** While Claude has subagents or
  commands in the background, or a native turn of its own, the session keeps
  its seat for an early move: that seat still has quota, so nothing is cut.
  It moves at the first boundary after that work ends. At a goal's
  continuation, the end of the native turn, an early move restarts Claude
  there, with nothing to cut.
- **A seat that is out cuts live work (#1794).** Its work cannot go on there
  anyway. The adapter keeps what ran on the disk (`seat-cut-NATIVE.json` in
  its state directory), ends Claude with that work (the bridge's whole tree),
  then the broker copies the history and moves the pin. What ran is the same
  list of background tasks the core is told of (#1798): a task whose
  notification came is over and is not cut, and each task keeps its task id
  and the tool call that started it. As the cut Claude ends, the core hears
  that no background work is left, so no goal waits for it. Each task is kept
  as not settled before the cut; once Claude is ended, what that process
  said through its end (frames queued while the broker was asked) settles
  it: a task that completed is told as ended, with its status and output,
  and never to be started again; one still listed at the end as killed. If
  the end does not come within 5 s, the task is told as possibly finished,
  to check before starting it again. A `system/init` (Claude says one with
  every prompt) reports the tasks that still run; only a new process starts
  with none. The new Claude, in
  the same native session, is told what was cut as Claude Code tells of
  background work that ended: one `<task-notification>` for each task, by its
  own ids, as a message of its own. It is written only when a committed
  prompt is given, which authorizes work again, just before that prompt,
  which waits for that native turn to end: the adapter never starts it on its
  own, also not after a Stop or as a worker opens. What it says goes to the
  turn that started that work, never into another request's prompt. A
  prepared turn that is never committed changes nothing of this, and a
  worker that dies first leaves the file for the next one, which tells
  Claude with its first prompt. The end of that native turn ends no turn of
  the core: if it fails (a 529, a refusal), the held prompt still goes, as
  its own turn, and the notice waits for the next prompt;
  only a Stop that ended it ends the held turn, as interrupted, its prompt
  never sent. The record goes only once a turn that read the notice ended
  well. If the record cannot be written, nothing is cut: the session stays
  and the turn is refused before work (`unavailable`). A native turn of
  Claude's own is cut the same way. The goal is the core's and is not touched. The
  adapter's log says `rotating seat: ... on SLOT -> SLOT`.
- **A stale copy on the destination seat** (left by a process cut mid-line)
  no longer blocks a move. When it diverges from the current history, the
  session is pinned elsewhere, nobody holds it open and nothing wrote it for
  10 minutes, the broker sets it aside as `NATIVE.jsonl.diverged-STAMP` (and
  its directory likewise), never deleting it, and copies the history. A copy
  that may still have a writer is refused as before.
- **A seat that refuses the turn before any work** (no model output, no tool):
  the refusal is recorded, the session moves and the prompt runs there. The
  core sees one turn. If that seat refuses too, the next one is taken. Each
  refused try leaves its prompt and the refusal in the native history.
- **A goal's continuation** asks for the seat too, before Claude gets it. If
  the seat is out, or the pool does not answer, Claude's turn ends and the
  continuation runs in a new Claude, on the seat the pool gives then (the same
  one included), or is refused. The kit holds it until then, and gives it only
  if the goal is still the active one it was granted for: paused or replaced,
  it is dropped and its turn refused once.
- **After work** nothing runs again (`quota_after_work`). The next turn moves.
- **No seat left:** the turn is refused with the earliest reset the pool knows.
  The person gets one notice with that time and the message waits.
- **Not moved in the turn:** one that took a correction. The core offers it
  again after its ordinary wait, with no reset: that notice names the next
  try, not a reset. Claude's own work no longer holds a move up (above), so
  the new core never reports `move_blocked` (#1666 stays for the old engine).
- **A refusal with no reset** proves nothing about the seat: the session stays
  and the core waits, as without a pool.
- **A session from before the pool** has no pin. It starts on the seat that
  holds its history, which must be in the pool; if none does, its turns are
  refused and nothing starts empty.
- **Payment.** The broker takes only a seat whose own subscription login it
  verified. With a pool the adapter removes every `ANTHROPIC_*`,
  `CLAUDE_CODE_USE_*` and `CLAUDE_CODE_OAUTH_TOKEN` variable from Claude's
  environment, and `CLAUDE_CONFIG_DIR` is the seat's. A seat that reports paid
  use is out for both engines as soon as it says so: until its plan window
  resets, or for seven days (the longest window) when it names none. Until the
  pool has recorded that, the adapter keeps it in its state directory and the
  session does not run, also after a restart. No billing setting is read or changed:
  whether a seat may go past its plan is set in the organization.
- **Nothing to read:** the adapter's log and the core name a seat by its slot.
  The account behind it stays inside the broker's process.

If the pool cannot be read, the turn is refused as unavailable and tried again:
Claude never starts on a default login. Claude
now starts with the first turn and not when the session opens, so a Claude that
cannot start shows as a refused turn.

## Claude through the seat proxy

A body that holds no Claude login goes out through the
[seat proxy](claude-credential-pool.md) of the pool's host, instead of the
pool above:

```
--option seat-proxy=on
--env ANTHROPIC_UNIX_SOCKET=SOCKET
--env ANTHROPIC_BASE_URL=http://localhost
--env CLAUDE_CODE_SUBSCRIPTION_TYPE=pro|max|team|enterprise
```

These are the variables of the old engine; the fourth, the placeholder, is put
by the adapter (`adapters/claude-contract/src/proxy.rs`), which takes every
other way to pay away from Claude. `seat-proxy` with `account-pool` is refused
as the entry starts, and so is the socket without `seat-proxy=on`.

- **Who began each turn.** Before each message goes to Claude the adapter
  tells the proxy (`POST /daimon/turn-origin`: session, hash of the text and
  origin). A turn that has a message of a person is `human`. One that has none
  is `automatic`: a goal, the heartbeat, a consultation or its return, the end
  of a worker, a reminder. A message that joins a running turn is told with
  the origin of that turn, whoever wrote it, as in the old engine: a person's
  message that joins an automatic turn does not count as theirs. The proxy's
  `"humanSignal": "heuristic"` is not needed, and is not to be used.
- **What pays.** Something else may stand at that socket and choose between two
  ways to pay: the pool, and a login of the body's own for when the pool's host
  cannot be reached (`adapters/claude/seat-route.py`). It names the one that
  serves the turn, `own` or `pool`, in the header `X-Daimon-Route` of its 204,
  and the entry shows that name as `seat` in `/v1/health` and in `/status`. It
  is what was said of the last message that Claude was given, whether it began a
  turn, joined one or was the next step of a goal at the Stop hook, and no proof
  of payment: a change between two messages shows at the next one, and one that
  was not given in the end changes nothing. Once it has named one, a message whose answer names neither
  of them (none, another word, a head that did not end, or no confirmation) is
  shown as `unknown`. The seat proxy never names any, and then nothing is
  shown. The seat of an account pool is told by `/status`
  alone, not by the health. **If in doubt, read the router's log**: it is the
  router that chooses, for each request, and it writes each change from one way
  to the other with its cause (`{"on": "own", "why": ...}` in the journal of its
  unit; `seat-route.py CONFIG ask` says which one it is on, and since when).
  That is where to see when such a body spends its own login.
- **When the proxy does not confirm it.** It would count the turn as
  automatic. A person's message is then not given to Claude: it is refused
  before any work, so the core keeps it, tells the person that it was not
  started and when it is sent again, and gives it again. One that would join a
  turn waits for the next. An automatic turn goes on after any answer, since
  it counts the same; with nobody behind the socket it is refused before work
  too. So it is with a proxy, or its bridge, that listens and hangs: connecting,
  writing and reading have three seconds in all.
- **No seat has quota** (429). The proxy says it as the provider says that the
  plan's is used up, with a window and its reset. Claude then ends the turn by
  itself at once, as with the local pool: "Not started (quota limit)", kept,
  and given again at the reset. The adapter interrupts nothing, so the model is
  never told that a person did. The next prompt says whose the copy is that
  Claude keeps of what was refused, as with the local pool. A proxy from before
  this names no window: Claude (seen with 2.1.354) asks it again for three
  minutes, and then the turn ends the same, with no reset. So it does where the
  loop guard keeps a session on its seat, since a console has to show those
  words. The proxy's own cap of a body's requests a day is no limit of the plan:
  it names no window, and the turn ends at once, "Not started (quota limit)" too,
  until 00:00 UTC.
- **No login serves now, or the provider is not reached** (529). Claude's own
  retries run, about three minutes; then "Not started (harness busy)", kept and
  given again. So it is where a seat is only overloaded and the others have no
  quota: it can serve a moment later, and the turn goes on, also after a tool.
  Where the provider refused the login of every seat, the proxy answers 429 from
  the second time on, with no window: after the same retries it is shown as no
  quota.
- **The breaker holds the session** (403). Only what no person began meets it,
  since a person's message ends the hold. It is refused before work, as the
  pool does.
- **The line breaks after Claude asked.** Claude asks again for about three
  minutes, so a proxy that is started again meanwhile serves the turn. After
  them the turn is uncertain, as when the provider is lost with the local
  pool: told once, and never given again by itself.

Checks: the rows "P Claude through the seat proxy" of
`tests/core_routes/topic_rows.py`, on the production entry, and "through the
seat proxy" of `tests/core_routes/pool_checks.py`. By hand, with a real Claude
Code and no account: `tests/core_routes/seat_proxy_real.py`.

## The Google accounts of Antigravity (#1691)

The owner may name several accounts, in order:

```
--option account=NAME=HOME      once for each
```

Each `HOME` is one account's own: its login and its settings. Their conversation
stores are links to one and the same store, so that each account loads the same
native session. Only the `HOME` of `agy`, and so of the commands it runs, follows
the account. The MCP servers and
everything else keep the `HOME` of the adapter's configuration (`--env`).

- **Before each turn** the first account with quota for the model serves, by
  `agy usage --json` (no model; kept for a minute). One whose quota cannot be
  read serves only if no other shows any. A change ends `agy` and loads the
  session again.
- **A refusal before any activity** (the quota sentence itself, alone or
  followed only by `It resets at` and a UTC time, or an error with the status
  429; not a text that quotes one or says more): the same prompt runs on the next
  account, and the core sees one turn. The account is left alone for that model
  until its reset, or ten minutes if it names none.
- **A Stop while the account changes** ends the turn: no account gets the prompt.
- **After any activity** nothing runs again (`quota_after_work`). The next turn
  changes.
- **None left:** the turn is refused with the earliest reset that is known.
- **Not moved:** a session with a daemon of `agy` at work, or in a turn of its
  own, which would end with the process. It waits for its account's reset.
- **Payment.** `agy` can go on with bought AI credits once the plan's quota is
  used up. So an account serves only while its
  `.gemini/antigravity-cli/settings.json` says `"useG1Credits": false` and names no
  `modelProvider` (an API key), and its `.gemini/config/config.json` does not turn
  credits on. Otherwise it is out, with the reason in the log, and with no other
  account nothing opens. The settings are read before each turn, and again
  right before `agy` starts and right before it gets a prompt: the turn is
  refused if they changed or cannot be read. These names were read in the
  program of 1.5.32.
  `GEMINI_*` and `GOOGLE_*` variables and the like never reach `agy`, and
  `--gemini-dir`, `ANTIGRAVITY_GEMINI_DIR` and `--settings` are refused. What an
  organization allows past its plan is set by its administrator and is not seen
  here: do not name such an account.
- **The log** names the account of each turn, by its name only.

**Its commands' `PATH`** is the adapter's `--env PATH=...`, nothing else: the
adapter adds no directory. On Ítaca the Rust toolchain of `rust-toolchain.toml`
is only under `~/.rustup` (there is no `~/.cargo/bin`), so a development body
names it there, with the owner's own commands:

```
--env PATH=/home/debian/.local/bin:/home/debian/.rustup/toolchains/1.95.0-x86_64-unknown-linux-gnu/bin:/usr/bin:/bin
```

**The store belongs to this entry.** A session has one worker, and the worker one
`agy`, so nothing here needs a lock between accounts. The old engine's workers
take turns on their store with a lock of their own (`holders/`), which this
adapter does not take: give the entry a store that the old engine does not use.

## Antigravity through its SDK runtime (#1789)

`daimon-agy-sdk-adapter` drives `localharness` (the runtime of PyPI
`google-antigravity`, pinned at 0.1.24) instead of `agy acp`. It uses the
signed-in Google subscription through an in-process bridge to Code Assist, with
agy's token refreshed in memory before it expires. It never uses an API key,
Vertex or ADC. For the configuration, the pinned binary, health
(`--check-bridge`, `agy-sdk-health.json`), the built-in skills, risks and the
fallback to the ACP route, see `adapters/antigravity-sdk/README.md`.

localharness sends every file the model looked at again in each request. Past
64 MiB the bridge leaves the oldest ones out of what it sends (never of the
native history) and tells the model so in their place. A turn whose request does
not fit even so ends uncertain.

## Processes that can outlive their starter (#1635)

The unit runs with `KillMode=process`, so a restart ends the entry only.

| Process | When the worker or the entry ends in order | When its parent is killed |
|---|---|---|
| Adapter worker | Its input closes: it finishes its turn, at most 30 min of silence, and leaves | The same |
| What a turn left running in the background | Lost with its worker, also where the entry died first: it ends, or (a process of a command, with Codex and `agy`) goes on unwatched. The next worker tells it once: the person, and the session in a message | The same as the harness; nobody but the harness's own word tells it |
| Harness, with its supervisor and bridge | Its worker ends it | Its input closes and it ends; one that does not is ended by the next worker, or by the entry |
| The owner's MCP servers | Their helper ends them when the harness closes it | The same |
| `ffmpeg`, the transcriber | The entry ends their group | Their input closes: the group ends at once |
| Seat broker, usage and version probes | Bounded by the adapter | End by themselves |
| Relay | A unit of its own | The same |

The worker that holds a session's lock writes in `DIR/adapter/adapter-NAME.owner`
which processes it started (number, start time and boot), for which session and
conversation, before it gives them work (`daimon_core::lease`). At its start and
every 10 min (`lease_check_ms`) the entry looks at the records whose lock
nobody holds, and ends the processes there, which no worker can follow. A
process that is not the one written down is not touched. A process is known
whole (number, start time and boot) from the moment it is started, while nobody
else can have its number, and one that ended before it was written down never
is: whoever has its number later is not taken for it. `GET /v1/health` lists
in `processes` what is alive: conversation, session, number, start and worker.

A worker is stopped with all below it before it is killed, so that none starts
another meanwhile. Whoever ends one, the host or the next worker, first makes an
empty file `DIR/adapter/ending-PID-START-BOOT`, and removes it once the end was
seen. That file is the decision to end exactly that process, and the reason to
finish it, whoever began it and why: they may have gone away before the first
stop, and then the process still runs. One that was stopped does nothing more,
and nobody lets it go on. The next worker of its session ends at once each
process that such a file names and that has that lock file open, in this
directory: the one that has the lock, also before its record says so, or one
that waits for it. A worker lets the lock go before it is gone; then the record
names it, and it is ended by that. Then its harness, and what else the record
names. Until the session is opened again, the process and the file stay there. If
somebody else kills only that worker, the harness it leaves is ended by the
record above. The entry forgets, with the records, the files of processes that
do not run. Only an empty regular file counts. Anything else with that name is
left as it is: it ends nobody, and an end asked for goes on and says it.

Only the owner of a session decides its own end, as nobody else knows what it
has not written. The next worker asks it and waits. By force nothing here ends
one but the mark of an end that was begun (above). An owner without a core leaves by itself once it has
nothing more to write.

The interrupt of a turn is passed on to whoever has it, and forces nothing. The
request says which turn it is of, or that nobody waits (`leave`), and the worker
that gets it decides when it acts, not whoever asks: an interrupt stops only
that turn, running or ended and not written yet, and `leave` never gives up an
answer that is not written. It looks again when the time it gave itself is over:
if its end would then lose anything but the outcome of that very turn, it stays
until the disk writes again.
What an owner said of itself holds for that moment only, and nothing keeps it. A
worker that hangs, that somebody paused, or that cannot write keeps its session,
also where it said that it has no core. After 8 s its next worker says once which
process it is, whether it is stopped and whether it is proven to be of this
state directory (`open_failed`, `holder`). What it may
have is not said, as only the process knows. A question to it has one limit for
connecting, writing and reading: a full queue holds nobody.

One rule holds for what a record names, for the entry and for the next worker
of the session:

| What it names | What happens |
|---|---|
| Runs, and is proven to be of this state directory | It is ended, and the session opens |
| Runs, and is not proven | It is not signalled. The session does not open beside it, as both would write it; the entry and its other sessions go on |
| Is gone | The session opens |

The proof is the directory the record says it was written in (path, device and
inode). A copy of the directory, or one that was moved, has another. The record
of a release before #1893 does not say it: there the process itself must write
a file directly in this directory, as the kernel shows it (`/proc/PID/fd`; a
harness has its log there). A path in its arguments, a file linked from another
directory and the socket's name prove nothing, and nothing makes up for a
record that names another directory. The holder of a held lock is asked,
stopped or ended only with that proof and with that very lock open. A process
that no record of this directory names cannot be known here: do not run two
copies of one state directory.

A session that waits, for either reason, has three ways on:

- By itself: its worker looks at the process four times a second, with no
  model, and opens the session when it ends.
- Meanwhile what is written waits, unsent. From the second try the person reads
  once in the conversation which process keeps it from opening, and that nothing
  here ends it (`Holder::told`). It is said to be of an earlier session of this
  Topic only where that is proven, as above. Where it is not, they read that it
  may be of another Topic, and that their word is not enough. `held` in the health
  (`waiting_session` is the one that waits, not the process's) and the alert
  `session_held` say the same, with its start too, and `processes` shows one that
  is not proven with `left` and the session its record is of. When another process
  is in the way, that alert is resolved and opened again.
- By hand. There is no command for it in this version. That its number, its start
  and `held` match does not authorise an end: they match too for the worker of
  another Topic whose record was copied here. Whoever does it looks first at the
  process's own state directory: the `--state-dir` in `/proc/PID/cmdline` of the
  worker, or of the worker above it, or for a harness left alone the file of it
  that `/proc/PID/fd` shows open. Only if that is this entry's `DIR/adapter`,
  `held` has `proven` and field 22 of `/proc/PID/stat` is still that start is it
  ended, on the word of the person who waits, with `kill -KILL PID`. The next
  worker ends the harness it leaves and opens the session. That person decides
  without knowing for sure whether an answer is lost. If it is of another
  directory, or that cannot be seen, it is not ended on this person's word: first
  find out whose it is.

A record that is there and cannot be read names somebody unknown. The session
does not open and says which file it is, the entry ends nothing of it, and
`processes` has it as `unknown`; the file stays as it is. Once the host has
started again it blocks nothing, as no process it named is alive. Before that,
whoever has seen that none of them runs may remove the file.

What a turn starts on purpose to outlive it is a unit of the user's manager,
which has a lease: an owner, a purpose and an expiry
([process leases](process-leases.md), `src/units.rs`). The same look, every
`lease_check_ms`, tells its owner once that the time is over.

## Telegram writes

The POST is made only after `sending` is durable (`Some(Ok(()))`). Only a
known-unsent write is owed again (no connection, or a 429); anything else (a
relay 502 after Telegram accepted, a lost answer, another refusal) leaves the
delivery uncertain, never re-posted by itself. No connection is also the
relay's own to Telegram: when it was not made (the name, a refusal, no answer to
it), nothing was written, and the relay says so in its 502 (`"relay":
"not_sent"`). Its log has each write that failed: the method, the kind of error
and whether anything may have been written. So does a cut after `sending`
is stored and before the POST: nothing tells the two apart, and later
deliveries go on.

The way out is the operator's (`src/deliveries.rs`, with the
`control_secret`): `daimon-entry deliveries CONFIG` lists the uncertain ones
of the conversation (id, revision, part, kind, since, first words); after
looking at the surface, `--resolve ID --revision REV --as arrived|send-again
--reason TEXT` settles one. The revision names the uncertain attempt that was
looked at, and there is no default: a delivery sent again and lost again has
another, so the same request, late or repeated, is refused (409). Sent again, it takes the ordinary path, so it arrives after what
followed it, and gets a receipt of its own. Anything not uncertain is
refused. The journal's `delivery` event keeps who and why.

A transient core failure leaves the item reserved; the conversation's later
items wait (order kept).

### One progress message per turn (#1931)

What a turn says while it runs stands in one silent message: each text it
completes is added to it by an edit, and nothing is taken away, save an answer
that was there already. Past 4,096 characters the next text begins a new one.
The answer is a message of its own, which notifies, and so is what answers a
message sent during the turn. A turn with one text keeps no progress message.

A text waits 2 s before it goes in, for it may be the answer, and those that
come meanwhile go in the same write. An answer that was already in is sent and
confirmed first and only then taken out (`editMessageText`, or `deleteMessage`
when nothing else is there). Each text is a delivery with its own receipt, and
the progress message is those with its message id (`progress.rs` of the core):

| What happens | What follows |
|---|---|
| Restart, or no answer that tells, during an edit | the edit is made again, later each time (1 s to 30 s), and holds no other message; if the text proves to be the answer meanwhile, it is taken out as one that was in |
| Restart, or no answer, while the first text creates the message | that text may be there and is never sent again; the Bot API cannot tell its id, so what follows begins another message |
| Restart, or no answer, while the answer is sent | the answer is uncertain, as any other; the progress message keeps it. Confirmed later, it is taken out; settled or dismissed by a person, it stays there for good |
| Restart between the answer and its removal | it is taken out then |
| 429 | nothing is written until its `retry_after`; then the same edit |
| "message is not modified" | done |
| "message to edit not found" | one new message with all that one held, and the new text |
| Any other refusal | the message stays; what follows begins a new one, silent too |

The core does this only for an entry whose writer can keep such a message
(`progress_message` of its configuration, on in `daimon-entry`).

**Status line** (`status_line.rs` of the core). Once a turn was quiet for 10 s
(no text of its own, no message of a person), its progress message ends with a
line like `Working · 12 min · 2 tools running`. It is written at most every
30 s, gives way to the next text, and goes when the turn ends. That a message
may hold it is stored before the edit, so a restart takes it out too. How many
tools run is what the adapter says (`work.tools`, contract 1.16); without it the
line has state and time only. A line brings no deleted message back: the next
text does.

**The text being written.** Above that line, and only with it, stands what the
turn is writing now: its latest draft, or the draft's end after "… " when the
whole does not fit. So it is seen after 10 s of quiet and renewed at most every
30 s, under the same limits as the line. It is no delivery and no state is kept
of it: after a restart it is seen again once the harness writes more.

- **No text completed yet:** the person sees "typing" for the first 10 s. If the
  turn is writing by then, the draft begins the turn's silent progress message,
  and the first text it completes takes the draft's place there. A turn that
  writes nothing gets no message.
- **The answer:** it is sent as always, and only then, there or uncertain, does
  what was shown of it go (the message is deleted when it holds nothing else).
- **A Stop, or a turn that ends without an answer:** the draft goes, the
  completed texts stay.
- **Telegram answers that first message late:** the entry waits 25 s for its id,
  longer than the relay waits for Telegram. A text completed meanwhile waits to
  go into it; an answer, and all else, does not.
- **Lost while that first message is sent** (a restart, or no answer from
  Telegram): it may be there and its id is not known, so it stays as it was and
  no other is sent for a draft. The next completed text begins a new one.

**Way back** to an entry of before this: it reads the state, but it neither
edits nor deletes a message that holds only a draft, and its next text begins
another. So go back with no turn running and no such message left. An `/icon`
that is still pending would reach it as a rename to an empty name, which the
relay refuses: let it end first.

Claude, Codex, Muse, Antigravity (SDK) and the ACP adapter all give drafts.
Over ACP, Antigravity gives none while it is not proven which work of the
session a message belongs to.

The relay lets an edit or a deletion reach only a message that it sent to this
conversation itself; it knows them from its log after a restart. A relay of
before this refuses every edit and every deletion, with two effects: each text
is a silent message of its own, and an answer that was already shown as progress
stays there too, so the chat has it twice. Restart the relay from the same
package before the new entry serves. Journey:
`tests/core_journeys/j_progress.py`.

### The format of a text in Telegram

The core keeps what a daimon writes as it wrote it, in markdown: that is what the
app, the history and the model read. The entry renders it when it sends it
(`Format` in `crates/daimon-entry/src/telegram.rs`), as Telegram's HTML and with
the renderer of the old engine, which both now take from
`crates/daimon-telegram-text`: answers, notices, the progress message and its
edits.

- **Long texts.** The core cuts a text at 4,096 characters of its markdown, and
  Telegram counts what is left once the marks are read, which is never more. As
  it cuts, it writes with each part what the part cannot say of itself
  (`segment::Cut` in `Delivery::cut`): the block of code it begins in, whether
  one it leaves open ends later, and whether a line goes on through the cut. A
  block goes on in the next message; a line that the cut goes through is shown in
  both as it was written. Nothing is worked out of the parts afterwards. A part
  of a record of before, or a draft that is shown only by its end, does not say
  it, and goes as it was written. Every message is well formed by itself, and no
  text of a progress message takes a mark of another as its own.
- **Nothing that is read is lost** but the marks of a format that is shown. A
  mark is one only in a pair, whole in its line; a block of code needs its last
  line. `2**10`, `src/**/*.rs` or a block still being written stay as they are.
- **A format that Telegram refuses** proves that nothing was published. The same
  text goes once more as it was written: one message, nothing uncertain.
- **What is read back by its words** when a person answers it (`/pending`,
  `/status`) goes as it is.
- **The relay** lets an edit through with `parse_mode` `HTML`. A relay of before
  this refuses it, and nothing is changed by that: the entry makes its edits with
  no format from there on, until it starts again. So restart the relay from the
  same package.

Journey: `tests/core_journeys/j_progress.py`, P20 and P21.

### What is written in the app, in Telegram too

A person with more than one client sees the whole conversation in each. What is
written in Telegram and its answer reach the app by `app_stream`. The other way
is `crates/daimon-entry/src/copies.rs`: what the paired person writes in the app
to this conversation, and what is answered there, is once in its Telegram topic,
under who wrote it and from which client, as the door recorded it. The answer is
under that message.

- **What.** The message and its files; the final answer and its files; the
  core's own notices about either, and about the conversation itself (its goal, a
  Stop), which the core says only where a person wrote last. An answer is copied
  by where it went, so one that a worker's end opened is too. Not a text written on the way to an
  answer, nothing for one person alone and no answer to a command. A text that
  comes after its turn is only in the client where the turn was answered. Of a
  recording, its words.
- **What was heard**, under where and when a microphone heard it, and who it seems
  to be: no client wrote it, so Telegram gets it here. Its answer is the topic's own.
- **Whose.** A message is the paired person's by the identifier they have on its
  client, and `Core::wrote_paired` is the one that says so: the same identifier
  on another client may be somebody else. Whom an answer speaks to is decided
  where it is made and written with it (`speaks_to` of the delivery): `paired`,
  `another` or `unknown`. It is of the messages it answers; of a goal's step,
  fixed as the step begins, that of the turn before it; and of a notice about the conversation, or a message of the core to it,
  that of the message which gives it its place. Only `paired` is copied. A record
  of an earlier release does not say it, so it is not copied; an earlier release
  reads a record that does.
- **When.** Once our side published it for the app, whether or not a device
  fetched it: with the app closed, Telegram has it. That is no proof of receipt:
  an uncertain delivery counts too, which the app may not have.
- **Nothing that is known later.** A message may be sent into a turn that runs,
  and its harness not have said, as the turn ends, whether it took it. Then whom
  the answer speaks to is not known, and what that turn gives is `unknown` for
  good (`Turn::took_unsaid`): its answer, its files, and what is made or revised
  once the harness says it. None of it is copied. The app has all of it, nothing
  waits, and the message itself is copied if the paired person wrote it.
- **As they wrote it.** Under a heading in bold, their words go with no format
  read in them. Only the lines that the door wrote before them, of where they
  marked a picture, are not shown: their length is in the original's envelope.
- **A copy is no record of the core.** It is no original, no delivery and no
  obligation: it starts, answers and closes nothing, and no turn waits for it.
- **Where.** The topic of the conversation that owns the turn, whichever window
  of the app it was written in.
- **How.** By the send loop, as an answer: the same format, pacing, budget and
  rate limit, without a sound. A message goes before what answers it. One that
  cannot be marked or is held takes no turn and holds nothing else.
- **Once.** `copies.json`, in the entry's directory, has the id of each one owed
  and marks before each write how far in it the write goes, with the heading it
  has. A restart, or an answer that was lost, counts as sent and goes on from
  there. Only what is proven not sent is owed, for a day.
- **From here on.** The first start copies no history. After a release that knows
  nothing of this served, it begins again from there: what was copied is not sent
  again, and what was missed is not told late. An earlier release does not read
  the file, so a way back needs nothing.
- **Kept.** Ids only, 256 at most. The bytes of a file stay where they were.

When Telegram deliveries go through the shared outbox (#2151), these go with
them: they are one more thing for that change to take over.

Journeys: `tests/core_journeys/j_copies.py`, X of `j_rewrite_entry.py`, and J22
of `tests/core_routes/journeys.py`.

## Requests across engines (`src/ledger.rs`)

- **Old asks new** (the Integradora asks #Rewrite): the old engine registers
  the obligation and journals the instruction (existing M4 code). The entry
  emits one ledger event per logical answer, classified by the shared rule;
  the old engine delivers it to the requester (existing code).
- **Results of earlier requests.** A request #Rewrite made through the old
  engine before it moved is answered by an event whose requester is
  #Rewrite. The entry receives it once, as an original by `session_result from
  <key>`.
- **New asks new, directly** (#1778). Each entry names its conversation in
  the shared flag store at start (`conversations`: id and name). When a
  consultation's selector names exactly one conversation the new engine owns
  (its key, or its name case-insensitive, with or without `#`), the asking
  entry writes it itself in one step: the request already `taken` (the old
  engine never sees it pending), its obligation (`direct:<requester>:<consultation>`,
  author with `direct: true` and the consultation) and its bound content.
  The asked entry's ledger pass takes the open direct obligations addressed
  to it with the door's checks and reception (`door::take`): ordered behind
  its journal, refused while a Stop of the requester settles or after it
  withdrew. Answers return as the same ledger events, delivered by the
  requester's entry. No old engine, no door and no Gateway restart are
  involved; a new entry is reachable as soon as it starts. Any other
  selector (a conversation the old engine owns, an unknown or ambiguous
  name) is published for the old engine as below. Journey
  `tests/core_journeys/j_direct.py`. Review of #1783: a selector in key
  form (`CHAT:THREAD`) matches only keys, never a title that reads like
  one; the request, its obligation and its content are one transaction;
  the asked entry applies `on_behalf` to the requester before it takes the
  request (a Stop in the requester's journal goes first); and the
  obligation's author carries the consultation's `depth` and whether it is
  an `arbiter` consultation, which the received original keeps
  (`Author::Session`): the five-hop limit holds across entries and an
  arbiter request is answered once, never forwarded.
- **New asks another** (#1728; `ask_outside` in the configuration; off
  without it). The core opens a consultation of a conversation it does not
  serve as any other (`outside_consult`) and queues nothing for it. Any turn
  asks, with or without a human original behind it (the gate was removed on
  2026-12-19); the chain-length limit and the loop brake bound a chain across
  engines, and a human Stop still revokes it. The turn's human original, when
  it has one, is the request's parent, fixed when it opens; without one (a
  goal's continuation, a heartbeat, a worker's end, another conversation) the
  request has no parent and stands on the asking conversation itself. Once the core committed it, the entry
  publishes it on the core's thread, when the outbox moved, as a pending
  request in the ledger keyed by the requester and the consultation id:
  only a committed consultation is published, and one a Stop revoked never
  is, also after a restart and /resume (a Stop withdraws in the ledger
  first, on the same thread). Publication, and the reading of refusals, take a direct
  admission, as the door does (a pass with neither takes none), so it waits behind any journal item of the conversation not
  applied yet (a Stop whose core commit failed), also after a restart. The
  request is one identity built from the committed consultation (requester,
  id, selector, text, parent, audience): the same again changes nothing,
  another under the key refuses the consultation, and only a request equal
  to it brings back an answer or a refusal for it (another's is kept
  unread, and only its own receipt closes it). The answers the entry emits
  as executor and its publications are attempted independently; the
  outbox cursor moves only when both wrote. The old
  Gateway takes pending requests on its engine-flag pass through its own
  `session_request`, with the consultation's audience (private: no topic
  report, on any route): it resolves the selector and decides as for any
  session. A selector is the profile's own (a stable `tID` or a one-token
  name) or, when none matches, a target's whole display title, without case
  and with runs of spaces as one ("Wiggle Stash"); several targets with that
  title are a clarification, never a pick. `general` names the integrating
  entry's topic, and so does that topic's own title. The request's author is always the asking
  conversation, whatever opened its turn. With no human message of its topic
  behind it, its record names that conversation (`asked_by`), says it asks on
  nobody's behalf (`on_behalf_of: null`) and gives the target no human
  authority. Either way the target works with the access its own topic
  has, as for the handoff of a goal round, and gains no other. The
  request stands on one inert parent of the asking conversation (one per
  admission epoch), or on the human's message. A requester born on the new
  engine (a topic the new core created) has no session in the old store:
  that parent is retained against an inert
  anchor session (no native thread, a fresh start forced, no title), only
  while the flag says the new engine owns it; no worker of the old engine
  runs it. The Gateway makes it at that topic's first request or, since
  #1917, when it journals the first Telegram message of an allowed human
  there, bound to the sender: `app_stream` writes under it, so the topic
  shows in DaimonApp and the Mini App. The limit of local dependencies of one original
  counts, for a requester of the new engine, only the requests the ledger
  still waits on (one answered, also without confirmation, or withdrawn frees its place): the core
  bounds its own chains (depth, loop brake, budget), and one human message
  may drive a long goal of sequential rounds (Ratios, 2026-12-20). The old
  engine's own turns keep the lifetime bound of 16. What it decides (no such topic, a topic with no session,
  itself, an arbiter, an archived one, the limit) is final: the request is
  `refused` in the ledger at once, with why and what the asker can do (the names
  there are, for a name no topic has). An admitted request's
  obligation (`author.consultation`) takes the request in the same ledger
  transaction; a store failure leaves it pending, for ten minutes at most, and then it is
  refused. A taken request never waits in silence (`answer_new_engine` in
  `src/app/session_requests.rs`, every two seconds): an answer the ledger
  missed is emitted again; one whose turn ended with no answer, or that the
  provider's quota or the old engine's global Stop ended, returns `final_unconfirmed`
  with why; one whose answer the ledger does not take, not taken by a door, or not started
  after ten minutes says so once, as progress. A real answer that comes
  later returns to the commission, which is still open ("A request of the new core in the old
  Gateway", below, has every state). A Stop withdraws the
  requester's requests (pending, taken, or refused and not read) with its
  obligations: one taken after the Stop is withdrawn from the start, and the
  Gateway dispatches such a request (first handoff, door resend, queue
  recovery) only while nothing of the requester waits in its journal (the
  order `try_direct` keeps: a Stop journaled while the requester's entry is
  down, or one whose withdrawal failed) and the ledger holds its obligation
  open, read in one snapshot of the ledger, so stopped work never starts, through live admission or
  recovery. Answers and refusals follow one keyed rule: received before (a
  lost acknowledgement), the same receipt; withdrawn, nothing; an open
  consultation, its return, which closes it only when it says so (see
  "Commissions and their ways out"); otherwise one late session result. A refusal is closed in the ledger against its receipt.
  Past the consultation deadline it is checked, not ended; the request
  stays. A request to a moved
  topic goes on through its door (#1694).
- **The old engine's earlier half** (consultations as ledger obligations,
  `cross_engine`), never switched on:
  **Old-engine addition (#1582, ~90 lines):** the old engine already
  retains an item with dedup `obligation:<id>` and hands it to a turn of the target conversation; the
  turn's prompt names the obligation, and once that turn has ended its
  final answer (or "ended without an answer") is emitted as one ledger event
  (`answer_flag_obligations` in `src/app/telegram_ingress.rs`). The row is
  handed like any retained return (#1576: retained → handing → queued →
  submitting → submitted, or uncertain when the turn failed past its
  submission point); a `submitted` or `uncertain` row whose turn ended
  becomes `answered`.
  **The turn that serves a consultation** (item 5 of the #1582 review) is
  linked to it when it is recorded: at the submission point the worker
  writes `engine_flag_return_turns(dedup, turn)` in the same transaction as
  the turn (`link_flag_return_on`), refused, and the turn with it, unless
  the return is `submitting` for that conversation, and never for a second
  turn. A return proven unsent goes back to `retained` without its link, so
  its next submission links its own turn. The answer is that turn's result:
  a later turn that quotes `[obligation <id>]` (a human citing it, a
  summary) is never read for it. The portable route (#1576) carries no
  consultation (a consultation to a Claude-served topic is refused with a
  ledger event), so it needs no link. A return submitted but never recorded
  as a turn stays unanswered until the consultation's deadline: no loss, no
  duplicate. The entry
  delivers the event: its return is a turn
  of #Rewrite; the receipt is the return original. A redelivery after a lost
  receipt finds the same return. A stop withdraws the obligation first; a
  later answer is receipted `suppressed:request withdrawn` and never read,
  also after resume (`suppressed:request refused` when the request was refused).

### A request of the new core in the old Gateway: its states

Three records hold it: the ledger (its row in `requests`, its obligation and
that obligation's events), the old store (the admitted request, its queued
instruction and the topic's results) and the asking core. Two rules, each
decided in one ledger transaction:

- **Refused or run, never both.** `settle_request` refuses only a `pending`
  request that has no obligation; `register_obligation` opens an obligation
  only while the request is not refused, closed, withdrawn or another
  obligation's, and otherwise records it `withdrawn`. Every dispatch (the first
  one, a door, the recovery of a stalled queue) needs the obligation `open` and the
  request not refused, closed or withdrawn, whatever an earlier version left.
  The target is the one of the admission: a pass that finds the request
  admitted in the old store reads no selector again and refuses nothing.
- **A notice is never the last word.** `emit_notice` writes only while there is
  no final event. `emit_answer` writes the topic's own answer whatever was told
  before, once per result, and says that it corrects the notice. The recovery
  looks at every open request, answered or not, and at the returned ones too
  when the Gateway starts or a write failed. While the old store has an answer
  the ledger did not take, no notice says there is none.

| State | `requests` | Obligation | Old store | If the Gateway dies, or a store fails, here |
|---|---|---|---|---|
| Asked | `pending` | none | nothing | The next pass takes it. |
| Admitted | `pending` | none | request and queued instruction | Nothing can run. The next pass finds the admission and registers its target. After ten minutes of failures (counted by one process) it is refused. |
| Refused | `refused`, then `closed` once read | none, or `withdrawn` if it had been admitted | nothing, or `withdrawn` | Final. The entry reads the refusal again until it is receipted. |
| Withdrawn (a Stop of the asker) | `withdrawn` | none or `withdrawn`; `returned` if it was answered before | nothing, or `withdrawn` | Final. A result written later, also by the recovery, is receipted as suppressed. |
| Taken, queued | `taken` | `open` | queued | Sent again by the next start or the stalled-queue recovery, under the open obligation. Ten minutes after it was taken, told once. |
| Running | `taken` | `open` | accepted, its turn running | The old engine's own recovery decides the turn; it is never sent twice. |
| Answered | `taken` | `open`; `returned` once a completed one is delivered | the result | Before the event is written: the recovery writes it. After: the entry delivers it under the event's id, once. A ledger that keeps refusing it: told once that the answer is kept. |
| Ended with no answer | `taken` | `open` | the turn over, or decided (quota, Stop) | After thirty seconds (none for a decision; counted again by a new process) the notice is written. |
| Notified | `taken` | `open`, with the notice | as above | The notice is delivered once; the commission stays open ([ADR 0011](adr/0011-commissions.md)). An answer is still looked for. |
| Late answer | `taken` | `open`, with the notice; then `returned` | the result | Written as any answer, with the correction. It returns to the commission; if the asker closed it before, it is a late session result. |

The provider's quota ends such a request: resuming one by itself at the reset
needs a caller with a turn of the old engine, which a conversation of the new
core has not. It is told so and asks again.

## Evidence

`tests/core_journeys/j_reverse_door.py` (CI, #1728): a moved topic asks a native
topic, a portable one and another moved topic, one result each, its private
question posted by no bot; the Gateway unable to admit (it waits, and goes
by itself), the asker down, final refusals, a Stop with the answer pending;
late, with restarts on both sides of the notice; a Stop while the request is
held before admission, and while its obligation cannot be recorded (with the
stalled-queue recovery), each never starting the work, with a fresh request
answered after /resume; a Stop after the notice; a refusal after the
deadline; a consultation the core cannot commit, one published after a
restart, a Stop before publication across a restart and /resume, a
conflicting key, and a lost closing of a refusal; a configured topic with
no session refused; a Stop whose core commit fails, released before and
after the publication fault, never published; another request's waiting
refusal and its answer across a failed conflict notice, neither read by
the consultation; an unwritten publication not holding a door answer; a
Stop of a moved requester journaled while its entry is down, with either
entry back first, and a Stop whose withdrawal fails, each holding the
handoff and a waiting refusal behind it.
`tests/core_journeys/j_unattended_asks.py` (CI): requests born in the
continuation of a goal, with no human message, to a native topic and to one on
each portable route (synthetic Claude and `agy` workers): the author the target
reads, one answer, the Gateway down as it asks, an answer the ledger missed
across a Gateway restart, a late answer, a refusal with the names there are, and
a turn or a worker that ends with no answer; the author as the target's own tools
give it; a final answer the ledger refuses past every grace, and one that follows a
notice, each lost across a restart, on every route; a request admitted before the
ledger had it, with its name made ambiguous, and one refused meanwhile; a turn
the provider's quota refuses. The exclusive decisions are also in
`crates/daimon-engine-flag/tests/crosscheck.rs` and
`src/app/general_fixtures_tests.rs`.
`tests/core_journeys/j_rewrite_entry.py` (CI, with the release build of the
old engine): the door (rows D1-D6: once across retries and each side down,
forgeries, Stop and the human first, a private request, a Stop still in the
journal), the exchange with counts, a lost ledger receipt, a
later turn that quotes a request never being its answer (row 2b), a lost
journal ack across a restart (same native session, seed given once, next
message a literal human original), Stop/Resume with a return pending.
Results in the receipt `rewrite-entry-20261213.md`.

## Limits (follow-ups)

1. **A human message routed to #Rewrite from DaimonApp or another topic is
   cancelled** (its card shows it); the human writes to #Rewrite in its
   Telegram thread. Answering at the origin needs an old-engine path that
   records a foreign answer as the routed instruction's delivery.
2. **Coordination on** (`cross_engine`, never switched on) needs review item 5
   first (see above). Only that earlier half refuses to consult an old topic
   served on a portable route. A request of `ask_outside` (#1728) is an
   ordinary session request of the old engine: a topic on Codex, Claude or
   Antigravity (`agy_cli`) takes it and its answer returns. Still refused, at
   once: a topic served by the Antigravity SDK worker (`agy_cli` off), which
   takes no session request from anyone. A topic of the old engine that works
   on such a request cannot hand it on to a third one from there. On a portable
   route its controller refuses every call in that turn, reads included, as
   for any request with no human original behind it.
3. P2: drafts (reactions and "typing": #1776); media are answered with a note
   and not read (later: read, #1554).

## Commissions and their ways out

A commission is work handed over: a consultation of another conversation, or
external work the conversation registered (ADR 0011). It stays open until
somebody closes it.

| State | What it means | Ways out the daimon has by itself |
|---|---|---|
| `asked` | no answer yet | the answer; at the check date the owner is told; the owner's `report` closes it |
| `answered` | answered without a report | the executor's `report` (it is reminded at the check date) or `<daimon-result>`; the owner's `report` |
| `progress` | something still runs | the same; a worker registered for it wakes the executor at its end, and puts the check off meanwhile |
| `blocked` | needs somebody, or its checks ran out; its owner is told, and `/pending` lists it apart. Only what was opened for the person is shown to them | any later answer, report or end of the work reopens it; the owner's `report` closes it |
| `done`, `declined` | closed | a new consultation that names it (a `follow` that reopens the same one is a later change); the owner's `report` with `declined`, while its executor is not done |

A request served here is reminded only while nothing works on it: while it waits
for its turn or runs, its check is put off. The reminder of one whose turn was
cut says that part of it may be done.

- **What waits for the person** is the same record in the same state: a
  commission of the conversation to itself, `blocked` from the start, that
  the daimon opens with `report` (`blocked`, `what` and why, no `commission`).
  The tool's text says when: only when a concrete next step is blocked until
  the person acts, decides or gives access. It is shown once and nobody is
  reminded of it; a Stop does not end it. The daimon closes it with `report`,
  or the person from their `/pending`: done, cancelled or answered. It is in the observation's
  `consultations` (`from` = `to`, no `wait`), closed ones too.
- **Work open at once** is bounded: at most `core.open_requests_limit`
  requests of a conversation (default 20) are unanswered at the same time. The
  next one is held, as below, until another is answered, closed or given up by
  its checks; those that wait go out in order, by themselves, and `/pending`
  lists them. A request with a `hold` of its own goes when its conditions say.
- **The person's message as it came**: `consult` with an empty question hands
  over the paired human's message the turn answers, word for word and labelled
  as such, with what it replies to as a marked quote. Never another person's,
  nor one only its writer may see. With one message of theirs in the turn, that
  one; with several, or in the turn of an answer, nothing goes: the tool lists
  them with their ids, and the session calls again with `message` (contract
  1.26, `hand_over`). Each goes once to each conversation, also when it waits
  for room (it says then that it is not delivered yet), and by whichever name
  it is asked for: where a second name turns out to be a conversation that has
  it, nothing is sent and the session is told. The tool says how the one that
  went begins. **Way back**: a core older than 1.26 drops the `hand_over` call
  and never answers it, so the tool waits until its turn is cut. Core and
  adapter go back together, as a crossing does: never
  one of them alone.
- **A held request** (contract 1.22) is `consult` with `hold`: what must hold
  before it is sent (`seconds`, `unit`, `file`, `after` other commissions of
  its own, all of them together) and `expires_seconds`, at most
  7 days, and 7 days where none is given. `/pending` lists it, with what it
  waits for and when it expires. Until
  then it is a commission of the conversation to itself, with the same wait
  and checker as a worker's; then the same commission becomes the request, in
  one commit, once, with no turn of whoever asked, under the authority it was
  asked with. Where it cannot be sent (it expired, a commission it follows
  ended `declined` and `after_any` was not given, a person stopped the
  conversation) nothing is asked and the conversation is told once, also
  across a restart. `report` with `declined` withdraws it. An earlier release
  would keep it and never send it, so `rollback-check` names it. The old
  engine's conditions on the target's `capacity` and on its being `idle`, and
  the operator's release or cancel of a hold, are not here (of its 12 holds in
  1,852 requests none used the first two): a request to a
  busy topic waits for its next turn, and one its quota refused is kept and
  tried again. Journey `tests/core_journeys/j_held.py`.
- **Who may say it.** Whoever serves it (`report`, `<daimon-result>`), and
  whoever asked: `report` with `done` or `declined` settles one's own
  commission without waiting for anybody.
- **Withdrawing.** `declined` from whoever asked withdraws the request; it
  needs nobody else, and no Stop. A request not given to its harness yet never
  runs. One already admitted goes on: its effects are not undone, and its
  answer is suppressed (kept in the ledger as evidence, never read). `done`
  only closes it: an answer that still comes is read as context. It works also
  on a request that the owner, its deadline, or a release where any answer
  closed the consultation had closed before, while the ledger still holds it.
  Between entries the consultation is withdrawn first, in the core's own
  record, and the ledger pass writes it in the obligation and the request; an
  answer that comes in between is suppressed too. The old engine reads the
  withdrawal in its next pass and withdraws its own request, so the row holds
  back no move of the topic that was asked. A conversation of the old engine
  that asks still withdraws only by a Stop. The withdrawal is a fact of the
  consultation (`withdrawn`): one closed with `declined` by an earlier release
  was only closed, and stays so; so is one withdrawn between #1968 and #1995,
  which kept the word and not the fact. Entries of different versions: one from before
  the withdrawal runs a request that already waited in its queue, and only its
  answer is suppressed.
- **Checks.** The first after `consultation_deadline_ms` (2 h in Ratios), then
  each twice as late, at most 24 h apart. After `commission_checks` (4) over
  the commission's whole life it is `blocked`, shown once, and not checked
  again; nothing resets that count, nor the loop brake's. A worker registered
  by the turn that takes the end of another counts for the brake as a
  continuation does; a braked conversation keeps the results that come in its
  queue, says so in the conversation, and goes on with the next message.
- **One that is held** (#1998): what is asked of a conversation that a Stop,
  the loop brake or its failed turns hold waits in its queue. Whoever asks it
  from another entry reads by what it is held, since when, what lifts it and
  how many requests wait there, in the answer to `consult` and in its own
  check of the commission, which follows whoever took the request, by its key,
  and gives its name where that changed. It is no return, opens no turn and
  lifts nothing.
  The entry of the held one keeps one row of it in the flag store (`holds`),
  written when that changes and removed when it ends. A row that cannot be
  read, or whose entry is not the process that has the conversation's writer
  lock now, is told as not known. Where there is no row nothing is said: an entry of an earlier release
  writes none. That release does not look at the table, so the way back needs
  nothing.
- **External work.** `register_worker` names a file, a unit or a time that
  marks the end. A mark older than the registration counts. The end comes
  back as an ordinary message with the evidence (the exit code when the file
  holds it, or the unit's), once, with or without a goal, also after a
  restart. Past its checks the mark is looked at once an hour, for seven days
  from the registration.
- **The harness's own tasks** become the same record when they outlive a
  turn, each one under the harness's own id, so two described alike stay two.
  Claude reports them with status, exit code and output file, and tells the
  model first: the core stays silent only where the notification Claude gave
  the model names that task and the native turn that read it completed. Any
  other turn or text is no evidence, and the core tells the end after the
  grace. What a subagent left running is told to that subagent, by
  Claude, while it works or waits for it (`parent_task_id` and
  `waiting_task_ids` in Claude's list): the core then stays silent, and the
  conversation hears of the subagent's own end (#1951). A subagent that failed
  or was stopped hears nothing, and Claude tells nobody else, so the core does,
  at once.
  One that waits stays listed until it ends for good. A task is called by its
  description or by the first line of its command, cut short.

  Codex reports its subagents' turns, with their status and thread; it has no
  exit code for them, and a replaced app-server leaves none behind.
  Antigravity over its SDK reports its commands, with their exit code, and its
  subagents; a daemon is on no list, as nothing waits for it. It gives its model
  each end in a run of its own, or in the turn that runs then. The ACP adapters,
  Antigravity's among them, report nothing: the answer of `register_worker` says
  so, and a file mark works there.

  The run in which the model reads of an end may outlast the grace. While it
  runs the adapter names that task in `reading`, and the core does not tell it:
  not after it completed (`told`), and at once where it was cut or its worker
  went away. No limit of time stands for that: past `turn_max_ms` the person is
  told once, the commission is marked (`stalled`), what waits for it (a restart,
  a crossing, another session) says so, and the end is still given to nobody else.
- **Between entries.** A report travels in the obligation ledger as an event
  of a kind both engines know (`completed` for done and declined, `progress`
  for progress and blocked) with `report.state` in its body. A conversation of
  the old engine has no `report`: its `<daimon-result>`, or
  `final_unconfirmed` without one, is read as `done` or `answered`, and at a
  check date it is asked once more under its own key (`<consultation>~<n>`).
  That reminder goes to the conversation that took the question, by its topic
  id, never to whoever has the title now; if the ledger does not name one,
  nothing is sent and the checks run out. Each check date allows one
  reminder at most, and only if the last question had been answered when the
  date came. A date that finds the answer still awaited is spent with no
  reminder, and an answer that comes later sends none by itself. The date
  that reaches the limit blocks the commission instead of asking, so there are
  at most `commission_checks` - 1 reminders. An answer that comes after that is
  read by whoever asked and leaves the commission `answered` (or `progress`,
  or closed, as it says): nobody is asked again, and if it is still open at one
  more date it is `blocked` again and shown again. A question is answered by the
  last event of its own obligation, and never by the old Gateway's notice that
  the request or its answer still waits there. The asker reads such a notice,
  and it is no return of the commission.
- **A handover** carries every result still to be read, not only the last one.
  A return has one id for good, that of the original it was born as: every
  copy of it is an original with that id, and the package of either side names
  the id with its text. Taking one in, from a package or from the journal, is an
  insertion where it is not there yet, so no order of moves gives it twice. One
  that comes for a commission its asker closed meanwhile is read as evidence and
  opens nothing. The check of an import reports a return its record lists and no
  document holds.
- **Rollback.** The records are optional fields of the consultation, the
  goal's wait and the original, so the earlier release opens the same store.
  There: an open commission ends at its next date with the earlier notice
  ("expired without an answer"), workers' marks are not looked at, a wait of
  several conditions uses only the first, answers to reminders are not
  returned, and a record that release rewrites loses the new fields. Before
  a rollback, list the open ones (`/v1/observe`, `consultations` in state
  `open`). An answer keeps the event id the earlier release computes for it,
  whatever its report says, so after a rollback no answer is given a second
  time. The earlier release also loses whose words a request stands on: see
  the known limit under "Another conversation's goal" at the top.

## Goal states and their ways out

Every state a conversation's goal can be in, and the call that gets it out.
No state lacks an exit from the session; the human's Stop is the human's.

One rule for every transition that makes a goal eligible to go on (set,
replaced, resumed from a pause, a wait or the brake; by the human or the
session; with a turn running or not): the core stores the goal's one wake
(`Core::became_eligible`). Once the conversation may run, the core continues
the goal in a turn of its own, with the plain continuation prompt (the wait's
prompt when a wait ended). The stop hook of a turn that ended in this process
may take the wake instead: the core waits `interrupt_grace_ms` after such a
turn's end before it starts its own, so the goal goes on exactly once either
way. On an idle conversation, or after a restart, no hook is to come and it
goes on at once. The pre-continuation check still applies (a spent brake, an
step the quota cut after work, a refusal's backoff, a hold); after a cut turn
the core's prompt says so. An entry from before that rule waits after a cut
step until somebody writes: before a rollback, `rollback-check` names such
goals in `notes`. Only harnesses with a native
goal are continued this way. With the harness's background work pending,
the core's continuation parks the goal until it ends, as a stop hook's
request does. Tests: `human_goal.rs` (also property tests over arbitrary
human and session sequences), `loop_brake.rs` (every holder × every actor and
operation, each row with its way out).

| State | From the session | From the human |
|---|---|---|
| None, or complete (cleared) | `goal_set` | `/goal OBJECTIVE` |
| Active | `goal_pause`, `goal_set` (replace), `goal_clear`, `goal_wait` | `/goal pause`, `/goal OBJECTIVE`, `/goal clear` |
| Active, waiting (`goal_wait`) | `goal_resume` (ends the wait and goes on), `goal_set`, `goal_clear`, `goal_pause`; any message, request or result wakes it | any message, `/goal resume` |
| Active, braked (the loop brake) | `goal_set`, `goal_clear`, `goal_pause`. The session never resets the brake's counters (the arbiter's rule): `goal_resume` answers why it is held and what lifts it, and continuations stay refused until then (a spent chain of consultations: no returned answer lifts it) | any message; `/goal resume`, also after the session resumed or replaced it (the human's resume releases whatever holds the goal: pause, brake or both, and starts the count again; it answers "nothing was paused" only when nothing holds it). `/goal` shows a braked goal as "held by the loop brake". The session's own ways forward are results it set up: a consultation's new answer, or its background work ending (for a stall) |
| Paused (by anyone, also by a Stop) | `goal_resume`, `goal_set`, `goal_clear`, `goal_wait` (resumes it to wait) | `/goal resume`, `/resume` when the Stop paused it |
| Any state, the conversation stopped by the human | refused (`paused`): only the human lifts a Stop | `/resume` |
| A continuation turn whose goal changed meanwhile (`goal_changed` for set, clear, pause, wait) | `goal_get` reads the current goal; `goal_resume` (never refused for this) adopts it for the turn, then every call acts on it | — |
| A call naming a turn that ended (`stale_capability`) | call again from the turn that runs, or outside any turn | — |
