# Integrating conversation controller

Product direction: [full roadmap and current continuous-voice plan](interaction-roadmap.md).

**Fundamental invariant:** a paired human original is the signal. Gateway retains
it, restores the receiver, verifies incorporation and projects the reply without
the human resending, asking or restarting anything. See
[Human original delivery](human-original-delivery.md).
Current execution: [DaimonApp issues](https://github.com/AlterMundi/DaimonApp/issues) and the [DaimonGateway milestone](https://github.com/AlterMundi/daimon-matrix/milestone/8).

The Gateway runs no turn: a conversation is answered by its entry on the new core
([core-rewrite-entry](core-rewrite-entry.md)). This document is about what the
Gateway still does for it: originals, Topics, the app's surfaces and the identity.

### Discover commands in Conversation

Enter `/commands` in the message composer to read the command catalog for the
current topic. The composer handles it locally without creating a message or
opening a native turn. Gateway resolves the pinned or replied-to topic by its
current owned reference and reports what Conversation exposes there.

For Claude, the configured adapter also reads the installed Agent SDK’s
built-in command names during initialization. It sends no prompt, persists no
Claude session, and loads no user or project command definitions for this read.
SDK discovery does not make a command executable from Conversation. Native
actions are advertised separately and stay on their typed receiving paths.
An unavailable adapter catalog leaves the local Conversation command visible.

## DaimonGateway and TeleDaimon boundary

DaimonGateway owns the authenticated owner socket, canonical originals,
session routing, one writer per native turn, pending work, recovery and
canonical results. Native harness adapters own execution and report the
session identity, submission outcome and controls they actually support.
Matrix authenticates bodies and records their authorized communication.
Gateway selects the execution adapter for new work. Existing work keeps its
recorded harness and native session.

### TeleDaimon runtime

TeleDaimon owns the Telegram Bot API, polling offsets, Telegram-specific
media, topic bindings and outbound delivery receipts. It should exchange
originals and authorized projections with DaimonGateway through the existing
owner API. Web and Matrix are independent clients of the same Gateway.
Keep one coordinator and journal. In particular, Telegram delivery failure
does not change native admission or invalidate canonical output.

Install the shared release executable as `daimon-gateway` and expose
`teledaimon` as a symbolic link to that same executable in the release
directory. The invocation name selects the component. Use
`daimon-gateway GATEWAY_CONFIG` and
`daimon-gateway --control GATEWAY_CONFIG …` for its owner controls.

Select `telegram.external_polling=true` on Gateway and keep its existing
database and owner control socket. Gateway uses the bot ID retained in the
journal. For a fresh journal, set `telegram.external_bot_id` to the
owner-selected bot. A conflicting ID is refused. The named Gateway entry
requires external or disabled Telegram transport and refuses bot credential
settings before validation can resolve them. The named entry also leaves the
legacy working-directory `.env` unread. Its external bot check and writer claim
share one SQLite transaction before journal recovery or administrator seeding.

Start exactly one `teledaimon ADAPTER_CONFIG` with the bot credential and the
same owner socket. TeleDaimon performs `getMe` and reports the verified identity
before polling. Gateway accepts the report only for its selected bot over the
existing owner-only Unix socket. The named adapter runs only the Telegram
poller. The historical executable name retains the embedded listener and
`--tele-daimon-poll` command for existing deployments during the transition.

The process opens neither the journal nor the native harness. TeleDaimon
executes retained text and file projections, ordinary JSON Bot API
operations, and direct multipart uploads in this mode. Commands, status
messages, drafts, callback answers, and topic operations use the same
owner-local transport. Gateway
rechecks publication authorization after TeleDaimon confirms readiness. It
receives typed provider errors without falling back to a second send. For an
ordinary upload the Gateway opens the selected local file, and the adapter
prepares the destination. The Gateway rechecks
authorization, then streams exactly the declared size. TeleDaimon sends the
multipart body and returns a typed Bot API result over that same connection.
The relay transfers file bytes without disclosing the Gateway's source path.
For an incoming attachment, TeleDaimon resolves the retained Telegram file
identifier and sends the extension, optional size, and bounded byte chunks.
The Bot API path and local Bot API storage stay with TeleDaimon. Gateway
retains the existing transfer limit and writes into its private temporary file.
A verified complete transfer is required before publishing the local filename.

Telegram supplies a chat-scoped media group identifier on each album member.
The adapter preserves it on each original update, and Gateway keeps the members
under their individual update IDs in the existing ingress journal. A separate
nullable column retains the group while the original JSON stays readable by
previous Gateway releases. An older adapter can omit the identifier on
redelivery without rewriting the original.
Conflicting known group identifiers for one update are rejected. Attachment-capable
portable topics collect consecutive members from the same verified sender, chat,
topic, and stop epoch within a short bounded window. Every member retains its
original ID and caption. Gateway rechecks the topic generation and commits the
aggregate instruction and the member dispatch states in one transaction.
The native reply anchors to the first member. A member that arrives after
aggregation is handled as its own original. A redelivery of a retained member
cannot start another submission.

For a scoped polling migration, stop the selected embedded consumer through
the existing receiving service procedure. Remove the Gateway's Telegram token
setting and environment binding. Start Gateway on the same database and
control socket, then start the external poller with its separate configuration.
Read back the retained cursor, native conversation binding, original history,
delegation revisions, pending originals, uncertain receipts and paused goal
accounting. An unconfirmed native acknowledgement stays uncertain. A retained
unsent original stays available for explicit recovery. An unconfirmed Bot API
send retains its publication and part IDs without an invented message ID.
Verify a new durable admission after TeleDaimon connects and one independent
Gateway original while TeleDaimon is stopped. To roll back,
stop the external poller first, restore the retained embedded executable and
configuration, then start the selected service with the current database.
Confirm that the first poll starts at the advanced offset and that the
results and Telegram receipts retained during external operation are still
readable. Submit one new selected original to verify embedded operation.
Previously uncertain sends stay uncertain and are not replayed.

Gateway also recovers originally selected routed results that were never sent to
Telegram. It records the projection selection before trying the transport. If
TeleDaimon refuses the first part before committing the operation, Gateway
releases that part and tries it again on adapter readiness or normal projection
recovery. A lost acknowledgement after commit keeps the part uncertain and
prevents resend. Results that were never selected for Telegram are ineligible.
The originating Conversation can read the retained result independently of
both outcomes.

TeleDaimon's polling loop depends on two Gateway operations. It reads the
retained next offset and submits a Telegram original for a durable admission
receipt. It advances only with the durable cursor supplied by Gateway. Before
each Bot API poll and before admitting a returned original, the adapter checks
the current Gateway's readiness. If Gateway restarted during a long poll, the
adapter can re-identify the verified bot and reattach its projection listener
before continuing from the durable cursor. A connection reset, broken pipe
or early EOF during the readiness read retries only that read for up to
seven seconds. A missing owner, exhausted readiness retry or lost admission
acknowledgement ends that adapter run. On systemd, configure the TeleDaimon
unit with `Restart=always` and a bounded restart delay (three seconds in the reference deployment). This also recovers an unexpected clean adapter exit. An explicit
`systemctl stop` stays stopped, so an operator can qualify the Gateway with
Telegram absent. After restart, verify the selected bot through the Gateway
owner socket and read back the durable cursor before claiming recovery.
Admission and publication acknowledgements retain their original uncertainty
semantics.

#### Gateway client API v1 on the owner socket

TeleDaimon submits each Telegram original with the `original.submit`
operation of `daimon.gateway-client/v1`, the operation vocabulary and schema
that web and Holodeck clients use over HTTP under `/api/gateway/v1`. The
owner socket is a second binding of the same API for an adapter that already
holds owner authority; the bot credential stays with TeleDaimon.

Negotiation keeps every mix of releases working. Both peers of earlier
releases reject unknown fields in the ingress frames, so neither ever receives
one:

- TeleDaimon's Ready request carries the optional
  `"gateway_client":"daimon.gateway-client/v1"`. A previous Gateway release
  refuses that Ready with `Invalid Telegram ingress request` before acting on
  it. TeleDaimon then asks the same readiness again without the field and
  keeps using the legacy Admit with that Gateway process. Readiness admits
  nothing, so that repeat is safe. After a Gateway restart (readiness reports
  the bot as not identified) TeleDaimon advertises again once.
- A Gateway adds `"gateway_client":{"api":"daimon.gateway-client/v1",
  "operations":["original.submit"]}` to its Ready reply only when the request
  advertised v1. A previous TeleDaimon release never advertises it, and therefore
  never receives the offer.

TeleDaimon checks readiness before each original, as before. It sends the
original as v1 only when that readiness announced `original.submit`. Otherwise
it sends the legacy Admit. Each update is sent once in one form; neither form is
repeated after a lost or uncertain answer. The v1 frame is the only key of
the owner request:

```json
{"gateway_client":{"api":"daimon.gateway-client/v1","operation":"original.submit",
  "bot_id":123,"original":{"transport":"telegram","id":"telegram:41",
  "update":{"update_id":41}}}}
```

The Gateway admits it through the same path as Admit: the same ingress
journal, topicless-to-general routing, album, command and rollout-hold handling
and durable cursor. It answers with the bare v1 object:

```json
{"schema":"daimon.gateway-client/v1","ok":true,
 "receipt":{"original":"telegram:41","transport":"telegram","admission":"admitted"},
 "next_offset":42}
```

`admission` is `admitted` (journaled and dispatched), `duplicate` (already
journaled; the same cursor and no new work) or `held_for_topic` (journaled
and retained until its created topic is ready). It records admission only.
Native acceptance, completion and delivery remain separate, later facts. A
refusal is `{"schema":"daimon.gateway-client/v1","ok":false,"reason":…}` with
`unsupported_api`, `unsupported_operation`, `invalid_original`,
`unsupported_transport`, `unavailable`, `not_identified`,
`original_id_mismatch` or `invalid_envelope`, and admits nothing.
`admission_failed` reports the same failure a legacy Admit returns as an
error and claims no admission. Any refusal, or an answer without the v1
schema, ends the adapter run exactly as a refused Admit does.

The canonical ID of a Telegram original is `telegram:` followed by the Bot
API `update_id` in decimal without leading zeros. The ingress journal keys
the original by that update ID. The Gateway's conversation input readers
already name it `telegram:<update_id>`, for example in the routing trace and
the Telegram input list. The Gateway refuses a frame whose `id` does not match
its update.

Rollout order is Gateway first, then TeleDaimon. Rolling the Gateway back to
the previous release under a new TeleDaimon returns that pair to Admit through
the refusal above. Rolling TeleDaimon back leaves a new Gateway serving the
previous adapter's Admit unchanged.

For an adapter-only release, check the candidate against the running Gateway
and retain the previous adapter selector. Restart TeleDaimon through the
receiving supervisor, leaving Gateway and its other clients running. Confirm
the loaded adapter, the verified bot binding through the owner socket, the
same journal and a cursor at or beyond its previous value. Check that retained
sessions and unresolved receipts are still available. If the candidate cannot
reattach, restore the previous adapter selector and verify those same
receiving signals before further Telegram activity.

For retained topic and artifact publications, Gateway selects the audience
and freezes the parts in the existing journal. TeleDaimon formats and sends
those parts. After the Telegram cooldown, it calls back into Gateway to
recheck authorization and reserve the exact part immediately before the
request. It returns an acknowledgement only for the selected chat and topic.
Gateway commits that acknowledgement and its reply mapping together. An
explicit rate-limit refusal can release the reserved part for retry. An
unconfirmed send remains uncertain through restart. In external mode, the
owner-only socket next to the Gateway control socket streams one bounded offer.
TeleDaimon prepares it and waits for the cooldown before requesting permission
to send. Gateway reserves the exact part once and grants egress. Loss before
the reservation leaves the part ready. Loss after the reservation records an
uncertain delivery. TeleDaimon readiness wakes the existing journal so ready
parts can continue without replaying uncertain sends. The compatibility calls
and the external projection share the Gateway pacing and rate-limit backoff
during this migration.

With `telegram.enabled=false`, Gateway opens the same owner API without a
Telegram token. In a combined instance with an independent Conversation,
unavailable Bot API identity leaves Gateway available with Telegram transport
disabled for that process. Startup does not use the retained identity to
poll. Menu or terminal polling failures leave the owner API available.
Configured Telegram destinations and pending receipts keep their existing
semantics. Restore a failed Telegram adapter through the ordinary operator
startup path once its connection is healthy.

Sessions sends paired-human Alerts and reads or updates the Telegram menu through
the same owner socket. The narrow request contains no destination, Bot API URL
or token. Gateway selects the paired human from its existing grant and rechecks
it immediately before authorizing TeleDaimon. The adapter checks its credential
fingerprint before using the Bot API. Alerts keeps its existing receipt writer
and checks live adapter readiness before claiming a pending delivery. A refusal
before authorizing Telegram is recorded as failed. A lost acknowledgement or
malformed upstream reply after authorization is uncertain. Traffic compares the retained
credential fingerprint with its existing meter journal and uses the configured
loopback health route.

Before changing an existing Sessions profile, run
`python -m dashboard.operator --config DASHBOARD_CONFIG prepare-telegram-split
--gateway-config GATEWAY_CONFIG --adapter-config ADAPTER_CONFIG --output
SPLIT_BINDING`. Add `--legacy-native-helpers` only when the installed Sessions
release excludes the native-only helpers from its web authority binding. The
command checks the old credential against the adapter and meter, verifies the
existing Alerts binding, and writes an owner-private compatibility record.
It does not dispatch Telegram. Select the new Gateway config as
`receiver_config` and the record as `telegram_split_binding` in Sessions. Keep
the existing state directory and companion grants. Web authorization checks the
retained binding locally while TeleDaimon is unavailable. Menu inspection,
publish and restore use the same typed owner control after activation. If an
older manual menu rollback is already bound to a different receiver config,
keep that record for its original profile.

### What is watched from outside

`[interaction.supervision] projection` names a file that the Gateway writes again every
five seconds, for its owner only: when it was written, and how many messages have been
with it for three minutes and with no conversation (`silent_originals`). Daimon Alerts
reads it with its `gateway_supervision` target and tells the person when it is older than
thirty seconds: a Gateway that is down or hangs cannot tell that itself.

## Using the integrating conversation

The browser entry uses [shared authentication](interaction-companion.md#browser-access)
and a remembered session through its registered home. The existing
Conversation view in authenticated Sessions and enrolled Talk devices use the
same retained conversation. Text and committed voice clips enter that conversation.
Talk starts a recording; a second press sends it. Holding the button discards the
current recording. Work continues while the device is disconnected.

Discuss normally, name the work you want to continue, or deliberately begin a
message with #Name. A reply to a returned result carries that session's context.
A new leading selector overrides that reply focus. If multiple requests fit,
clarify which work you mean; the controller does not infer a new task merely
because the intended correction is unclear. Existing context can keep progressing
while that decision is unresolved.

Later input reaches a selected running worker through native steering. Input
retention, native acceptance, declared incorporation and verified task behavior
remain different facts. Stopping spoken playback does not cancel the worker.
Use the selected work session's explicit controls to change its execution.

Expand **Routing monitor · your inputs and destinations** to inspect the retained
original text or voice transcript, actual destinations, exact forwarded originals
and correlated session results. Long text has read-more controls. A message that
has not been routed remains visible without an invented destination. Refreshing
this view never transcribes, dispatches, retries or renders speech.

For a selected desktop/device display, an operator can enroll a separate expiring
read-only credential and open ?view=monitor without Telegram. This reuses the
same renderer and gives no message, question-answer, audio or session-control
authority. See [standalone monitor setup](interaction-companion.md#standalone-read-only-routing-monitor).
The ordinary Talk credential can inspect its canonical web input traces. The
separate monitor can also read retained legacy Telegram routing originals and
has no input, playback or session-control authority.

An explicitly selected original with one current accepted instruction can
also carry `active_execution` on its route. The owner observes the exact
instruction and local turn in its live routing handle and current retained
native collection. The proof contains the running state, instruction ID and
local turn ID. It disappears on terminal execution, changed binding or a
held route. Admission remains recorded separately. Automatic fan-out and
unqualified later physical continuations carry no active proof. This is an
observation for a consuming app to recheck, not a new edit grant.

The owner console also supports bounded original-scoped result continuation:
`input trace-results ID INSTRUCTION BEFORE` and exact association readback with
`input trace-result ID delivery:UUID`. Current traces advertise `result_pages=v1`
and per-route `results_cursor`; the existing trace stays bounded to eight results
per instruction. These are read-only native operations, not additional browser
write grants or work admission. See the public-native voice guide for return
cursor ownership and unchanged unknown-effect fences.

The integrating conversation retains conversational continuity while independently
running native sessions retain their own work. Native input identity, request
relations, output identity and publication are distinct. An acknowledged steer
proves admission; a worker's coverage declaration identifies what it reports
addressing; behavior checks establish whether the requested change actually
occurred. Finishing a physical turn does not complete all application requests.

## Explicit coordination budget observation

Matrix #312 owns finite coordination roots and their conserved call/charge
allowances. The continuing Interaction integrator remains the conversation owner;
I/O is an ingress/egress adapter, never a second reasoning session. This view
adds no peer attention, executor, inference route or default spending allowance.

When configured and granted, **Conversation settings → Coordination budgets** reads the
existing authoritative Matrix journal on opening or explicit Refresh. There is
no polling, browser balance cache or second accounting database. Each card shows
the exact approved objective, participants, expiry, queued/admitted work, and
Tribe/being/episode available calls, spending, reservations and uncertainty.
Per-route constraints remain diagnostic: one exhausted instruction does not imply
that every route is exhausted. A retained allowance notice is historical; current
balances may change when uncertain usage is reconciled. Refresh replaces the card
rather than accumulating another notification.

The owner selects at most eight existing roots in optional receiving configuration:

```toml
[coordination]
enabled = true
# Existing isolated Matrix operator prefix, with the owner's journal/trust options.
command = ["/absolute/path/to/matrix-operator", "--existing-owner-options"]
store_id = "00000000-0000-0000-0000-000000000001"
principal = "selected-existing-principal"

[[coordination.episodes]]
account_id = "selected-existing-episode"
instruction_file = "/absolute/private/existing-approved-instruction.json"
task = "Exact task text whose SHA256 is in that approved instruction"
```

These are placeholders, not activation defaults. The command must support Matrix
`episode-report -- ACCOUNT_ID` (PR431); it must address the single authoritative
accounting domain, not an independent per-host balance. The app pins the exact
instruction, checks its store/principal/task hash and report membership, and
rechecks the binding before returning. Journal schema3 stays readable without a
notice; the owning operator may explicitly enable reporting schema4, which adds
one stable notice slot per existing episode and preserves signed originals.
The app never migrates a journal, sets limits, reconciles usage or starts work.

The authenticated GET `/api/interaction/coordination` accepts no account, command,
path or trust selection from the browser. Existing full-owner access can read;
shared-login and Companion conversation grants require explicit
`coordination_access = true`, default false. The existing shared-auth identity
checks remain in force. An owner can change an existing device grant with
`python -m dashboard.companion --config CONFIG coordination GRANT_ID --allow`
(or `--deny`), without re-enrollment or changing its credential. Read-only routing
monitors cannot access this endpoint. Authorization is checked again after the
read. No provider credentials belong in this configuration or browser response.

Reads are single-flight, with at most two child processes, five seconds and2MiB
per selected root; cancellation/timeout closes the owned process group. No shell
or background task is installed. Unavailable/mismatched reports return a bounded
503 without partial private data. Ship the whole dashboard Python package,
including `coordination.py`, with the matching frontend; use the existing scoped
receiving adoption and preserve concurrently selected voice/native software.

This view is read-only unless the separately provisioned human control below is
present. Integrating writer/return adoption, actual exclusive inference-route
enforcement and real participant use remain distinct #312 delivery requirements. A UI fixture, merge or installed
reader alone does not prove those effects or authorize autonomous activation.

## Configuration and explicit selection

```toml
[interaction]
human_id = 100
chat_id = 100
topic_id = 1

[[interaction.targets]]
name = "Nexus"
topic_id = 7

[[interaction.targets]]
name = "Research"
topic_id = 8
```

At startup, an explicit integrating entry creates only its missing local session metadata for an already allowed owner. It performs no native/model request and preserves existing bindings and settings. An unallowed owner or another owner's existing entry is refused. No priming human message, model turn or manual database seed is required.

Use actual existing owned bindings. The entry and targets cannot overlap the
bounded I/O profile. One selected shared native App Server remains the owner.
Names are human selectors; `#t7` selects the stable configured topic directly.
Duplicate names require explicit selection. A stable selector cannot alias a
different destination. Only deliberate top-level selectors route: quoted code,
quoted hashtags and incidental mentions remain ordinary content. An explicit
selector overrides inherited reply focus.

## Read-only session observation

Use the [coordination graph](coordination-graph.md) for bounded, attributed
local dependency state across conversations. The existing session cards below
continue to provide per-topic and native activity detail.

`/interaction` cards now read a bounded, owner-scoped SQLite snapshot containing
its admitted-input sequence, latest return reservation, recorded local execution,
last retained canonical native item, pending questions/tasks and known presentation
gaps. Each card identifies the source session, native binding and observation time.
Pending items retain their owning turn and ID; their existing worker `/pending`
surface remains the place to answer them.

Native activity is sampled separately through the existing bounded read-only
`thread/read` adapter. Reads run asynchronously so disconnected status cannot
block new input. A changed binding, unavailable daemon or unknown native status
produces an explicit unknown state. Local recorded execution, native activity,
worker coverage and completion remain separate observations. Reading status never
submits a turn, steers, resumes work or advances an instruction sequence.

These cards explicitly describe their bounded, unreconciled native-history
coverage. Presentation gaps remain visible even when newer native activity is
available. They are the deterministic observer surface; durable incremental
history reconciliation and semantic summaries remain subsequent observer work.

## Creating a distinct work session

A being creates a Topic with its `create_topic` tool, and its person in the app or in
Telegram: [core-rewrite-entry.md](core-rewrite-entry.md#a-topic-that-opens-by-itself-1778).

## Standalone conversation timeline

The standalone client presents saved human inputs, integrating-session commentary
and canonical answers in one chronological stream. Receive/observation timestamps
come from the existing input and native journals; refresh updates existing cards
rather than adding another copy. The routing graph and full trace remain separate
inspection tools. Conversation opens directly on its recent timeline and updates
it automatically. Commentary is attributed progress, never a final answer or proof
of task completion. Worker commentary is exposed only when the original native observation retained a web return selection; switching to a direct topic never enrolls later direct progress into the web chat. Real provider duplex voice acceptance remains unfinished.


The stable integrator controller exposes `conversation` and `conversation_part`
for the same scoped progress and answer sources the web client displays. Reads
reuse presentation cursors and source revisions and do not dispatch, synthesize,
or claim hearing. The integrator can consult returned evidence when the human
refers to an answer from a worker; it keeps that evidence's session authorship
rather than injecting it as new human speech. Native worker progress snapshots
its web source at first observation. Duplicate native observations retain that
original scope, and old progress without a recorded web source is not imported.

Exact saved text parts and the source checks for ordinary audio resolve through
a read-only SQLite connection, using one committed snapshot for each part.
An in-progress journal write can finish independently of these reads. The
audio route still checks the exact source again before releasing the waveform.

If the owner socket closes before acknowledging an exact part read, the
dashboard returns a temporary read failure for the client's bounded GET
recovery. A confirmed revision conflict keeps its separate response and is
read back only after choosing the new revision.
Visibility, revision and offset checks use the same rules as the canonical
timeline.

Compact worker updates offer **Reply to this update** when the receiving native
backend advertises `can_reply_updates`. The selection freezes that source ID and
revision even when a later update replaces the preview. Native worker progress
and final messages resolve through the same owned presentation source; direct
work that never selected this web entry remains unavailable. The backend fences
source revision, target ownership and current native binding, including changes
during ASR preparation. The original text remains unchanged; the existing relay
`selection.reply` provenance carries the compact reference. The receiving session
can read only the needed exact-revision part with `conversation_part`. A reply to
an update is neither completion of the previous task nor a request for workers
to arbitrate its destination.

For an interruption or reference to spoken text, `playback_context` reads only the
selected original's frozen device report and a bounded exact-revision source
window on demand. See [interrupted-source inspection](interaction-speech.md#on-demand-interrupted-source-inspection).
This is advisory evidence, not a hearing receipt or an automatic resume command.

## Generated file return

See [retained generated files](retained-artifacts.md) for the explicitly configured
immutable artifact store, logical audiences, device file entitlement and recovery.
File preparation runs independently of native conversation progress.

### Owner-selected standing identity for Claude, Antigravity and Muse

Gateway can read one UTF-8 standing identity file from the receiving being's
identity checkout and compose it into the Claude Code system preset. Select this
in the local Gateway profile:

```toml
[identity_prompt]
being_ref = "dm:being:v1:example"
file = "/absolute/owner-controlled/identity/checkout/standing-identity.md"
claude_topics = [123] # Gateway session record IDs
claude_all_topics = false # true opts in all owned Claude topics, including future ones
claude_identity_first_topics = [123] # legacy subset, custom system prompt
identity_first = true # default; false rolls back to the append placement
identity_first_disabled_topics = [] # per-topic rollback while identity_first = true
codex_topics = [] # native Codex topics carrying the same file
codex_all_topics = false
claude_matrix = false
```

The source is a regular file owned by the Gateway user, with no group or world
write access, at most 8 KiB. Update its bytes atomically. Gateway reads them at
turn preparation and checks the selected, authenticated worker's being. Claude
receives those bytes first in the preset's append, before Gateway's other
guidance. The preset's own base instructions retain their position. For a
selected route, Claude removes the legacy `## Essence floor` section from its
existing body guidance before assembly. Tools, turn authority and Claude native
session selection use their existing inputs. Each new SDK invocation, including
native resume, carries the same selected source independently of chat history.

Identity first replaces the harness's own base prompt. The standing identity
opens it, followed by that harness's reviewed operational appendix: the
installed default prompt minus its role framing, versioned per harness release
in `adapters/claude/identity-first/`, `adapters/codex/identity-first/` and
`adapters/muse/identity-first/`. Each appendix has a `.source.json` with every
captured block tagged keep or drop. `scripts/harness_identity_appendix.py`
recaptures the installed Claude Code or Codex prompt inertly (loopback server,
placeholder key) and fails when it no longer matches, so a CLI upgrade is
noticed. Claude's three workers (SDK, console, Code Mode) compose identity,
appendix and then Gateway's guidance; the newest appendix not newer than the
installed CLI applies. Codex receives identity plus appendix as
`baseInstructions` on thread start and resume; a model without a reviewed
appendix keeps Codex's base instructions and gets the identity at the start of
its developer instructions. Antigravity exposes only an append slot. Muse
exposes `run.system_prompt`, but it stays at `run.system_prompt_append` until
replacement and readback are verified on a real provider.

Identity first is the default for every selected topic;
`identity_first_disabled_topics` and `identity_first = false` roll it back for
a topic or the whole being. The legacy `claude_identity_first_topics` subset
still selects Claude topics. For Claude, the identity-first prompt is followed
by Gateway's Claude operating guidance. The installed SDK still
prepends its own short platform banner on the provider request. Remove the
session ID from this subset to restore preset plus append, or remove it from
both lists to withdraw the standing file when all-topic selection is disabled. The Matrix route remains
preset plus append. Changing this selection does not change the native session
scope or tool inventory.

Antigravity (agy ACP) and Muse topics select the same file with their own
lists, each at the highest instruction rank its client protocol exposes:

```toml
[identity_prompt]
antigravity_topics = [123] # or antigravity_all_topics = true
muse_topics = [124]        # or muse_all_topics = true
```

agy receives the bytes in `session/new` and `session/load` as
`_meta.antigravity.systemPrompt.append`, which agy advertises in `initialize`
and appends to the end of its system instruction. The worker refuses to open a
session when that capability is absent, and attests the SHA-256 of the bytes it
placed in `prepare_submission`; Gateway requires that digest before it commits
the original. agy keeps the append with the native conversation: identical text
is not repeated on load, and a changed revision is added after the earlier one.
Start a new native session to drop an earlier revision.

Muse receives the bytes as `muse serve -c run.system_prompt_append=...`, an
append to the provider's base (system) instructions. Muse records the effective
value in a durable `runtime.session.metadata` record before each run. The worker
reads that record for the run back from the session log and reports its digest;
Gateway accepts a completed or subscription-limited Muse reply only with the
selected digest, otherwise the result stays uncertain. Muse keeps the last append
on the session when a later host omits it, so withdrawing the selection does not
clear an existing session. Providers without base instructions, such as Muse's
echo provider, refuse the run instead of running it without the identity.

Read back each harness with `daimon-gateway --identity-prompt CONFIG SESSION_ID
claude|antigravity|muse`. To check that the served text equals the identity
repository's main, run
`scripts/standing_identity_parity.py --gateway GATEWAY --config CONFIG --topic
SESSION_ID --repo IDENTITY_CHECKOUT --ref origin/main --path IDENTITY_FILE`. It
reports only digests, positions and the commit, and exits 1 when a harness is
unselected or differs. CI runs it against the built executable with a fixture
repository (`tests/standing_identity_parity_io.py`).

Each being's standing identity is rendered from one shared template, so every
daimon receives its own text: its name, and the sections that apply to it (for
example, the Claude team-pool section only for beings that use that pool). The
template and the being's fields live in the identity repository; render with
`scripts/standing_identity_render.py TEMPLATE FIELDS` and commit the result as
the identity file. Add `--template TEMPLATE_PATH --fields FIELDS_PATH` (paths
inside the identity repository) to the parity check to also require that the
identity file at the ref is exactly the rendered template
(`tests/standing_identity_render_io.py`).

Real-binary readback without accounts or provider traffic:

```sh
AGY_TEST_BINARY=/absolute/agy node --test adapters/acp/antigravity-turn.test.mjs
MUSE_TEST_BINARY=/absolute/muse-bin node --test adapters/muse/turn.test.mjs
```

The agy case uses a loopback Gemini endpoint and checks that the provider-facing
system instruction ends with the identity on fresh and loaded sessions. The Muse
case uses the echo provider and reads the durable record.

A paired Qwen profile can select an owner-controlled `standingIdentityFile`
for its native ACP system identity slot. Supply the harness identity sentence
and the standing identity in that one file. Qwen continues to compose its native
operating rules and tools around this slot.

Before advancing a selected Claude Code version, run the loopback probes with
the selected SDK and executable. They use a synthetic provider and no account:

```sh
node tests/claude_identity_preset_probe.mjs SDK_MODULE CLAUDE_EXECUTABLE PRESET_SHA256
node tests/claude_identity_tools_probe.mjs SDK_MODULE CLAUDE_EXECUTABLE
```

Compare the preset digest to the previously qualified version. For Claude Code
2.1.325 the fixture digest is
`e9a2314bff7b54ba8d4c6e0c23b6cbb7991c7045d79bf2497bbb41b810012e49`.
Review the operating guidance when that comparison changes, then qualify tools
and steering together again.

Use `daimon-gateway --identity-prompt CONFIG SESSION_ID` on the operator host to
read the configured content, source file, SHA-256 revision and position. Use
`matrix` in place of the session ID for the separate Claude Matrix entry.
SESSION_ID is the Gateway session record ID (`sessions.id`), not the Telegram
thread ID. A null result means the supplied config does not select that route;
the command then says so on stderr.

Write the identity file only with the validating writer:

```sh
daimon-gateway --identity-check CONFIG CANDIDATE   # validate, write nothing
daimon-gateway --identity-write CONFIG CANDIDATE   # validate, replace, read back
```

The writer refuses text that is empty, not UTF-8, contains NUL or exceeds
16 KiB (our own limit, not a provider's). It keeps the current valid revision as
`<file>.last-valid`, replaces the file atomically (0600) and reads it back as a
turn would; on a failed readback it restores the previous revision.

A file edited some other way is still guarded (#1602). When it is invalid,
every turn is served the last valid revision instead of being refused, the
preview reports `"served_from": "last_valid"` with the fault, and the Gateway
raises one incident per invalid revision: an Alerts incident for the human
(phase `standing_identity`, when `[alerts.service]` is configured) and
an attributed notice to the daimon's Claude-served general. The alert loop
reads the file even when no turn runs, so a bad edit is found within one
interval, and a turn that finds a new fault wakes it at once. Both are resolved
when the file is valid again. Only when no valid revision was ever kept are
turns retained as before. Preview uses
the supplied profile and does not contact a provider or assess the currently
selected runtime. Keep the path and raw output in the owner's operation scope.
To roll back the configuration, restore the previous selection.

#### Where a body's identity goes on Claude

The standing identity is the route for a being's identity on Claude, Antigravity
and Muse. Put what the being
must always know (its name, its paired human and how to address them, who is
who in its tribe) in the being's fields of the identity repository and render
it with `scripts/standing_identity_render.py` as described above.

A Claude turn of the new core starts with no setting sources, so it reads no
`CLAUDE.md` of its `configurationDirectory`: what a being must know goes in its
standing identity.

### Visual placement of referenced replies

The standalone timeline places a human reply immediately below its exact visible
source/revision, with sibling replies ordered by their original capture times.
Unrelated subsequent updates remain outside that reply group. Capture timestamps,
canonical input identity and compact routing references are unchanged. An update
that coalesces away after the person answers retains a compact referenced-update
anchor from the exact still-retained source; it is not a newly authored update.
A changed/missing revision is never substituted as the reply parent. Refreshing
moves existing nodes and preserves expanded text, media and drafts.

## Explicit human coordination pause — Matrix #312 / Telecodex #529

The existing budget card offers **Pause new coordination** / **Resume
coordination** only when its configured operator and the authenticated person's
actual control grant permit it. The displayed account revision is part of the
request. Pausing fences new provider/native work; it does not certify an active
process stopped, refund fuel/unknown charges or change a limit. Resume never
starts or repeats work. Existing exact cancellation remains the active-process
interruption path; global Stop still requires its own human consent.

Normal `create_app` has no funding-control adapter. The owning trusted frontend
may compose its EXISTING `HumanExecutionOperator` and external signer using
`dashboard.coordination.HumanControl`; no key/trust loader, new login, signing
service or balance store is provided here. Provision this only outside
model-controlled processes/state, under the existing human-frontend isolation
contract. Account authority, finite allowances, prices and inference selection
remain actual owner decisions. A read grant never authorizes signing.

```python
# Illustrative host composition, not an activation configuration or new signer.
# Existing bindings share the single authoritative journal/accounting domain.
def operator_factory(authenticate):
    return HumanExecutionOperator(
        challenge_path=existing_challenge_journal,
        bindings=existing_codex_hermes_bindings,
        authenticate=authenticate,
        signer=existing_external_signer,
        challenge_id=existing_challenge_id,
    )

control = HumanControl(operator_factory, human=selected_human_id,
    principal=existing_funding_principal, store_id=existing_journal_id,
    runner_type=selected_existing_runner)
app = create_app(existing_config, existing_provider, coordination_control=control)
```

The adapter binds the actual authenticated HTTP invocation into the existing
human challenge frontend. Its authentication predicate checks exact invocation
identity and revalidates the current web grant at the frontend boundaries;
peer/model-shaped metadata cannot satisfy it. The factory must use that predicate,
retain its existing trust/signing custody and provide the actual matching store.
The budget configuration pins at most eight existing episode roots, their exact
instructions and objective hashes. No browser value selects a path, command,
principal, signer, journal or new account.

Shared login requires the separate explicit
`shared_auth.coordination_control_access = true`; it includes budget reading.
An existing Companion device can receive or lose the same operation permission
without re-enrollment using the existing command:
`python -m dashboard.companion --config CONFIG coordination GRANT_ID --control --allow`
(or `--deny`). Revoking its ordinary coordination read permission also revokes
control. Monitors remain ineligible. Even a permitted device cannot control
funding without the actual matching host operator binding. Full-owner HTTP
access likewise requires that binding; credentials are never shown to models
or placed in browser storage by this integration.

`POST /api/interaction/coordination/control` accepts only the exact configured
`account_id`, `expected_revision`, boolean `paused` and bounded action `nonce`.
Existing authentication, Origin/CSRF and before/after-I/O grant checks remain.
There is one application action slot per configured root/person, at most eight,
inside the existing `actions` journal. Exact duplicate HTTP requests return the
same retained result; changed reuse is rejected. A lost/uncertain commit blocks
another action, including one carrying a new nonce. The client checks the same
original action after a lost return; it never auto-resumes or retries model work.
An owned write completes and retains its outcome even if the HTTP caller leaves.

The canonical signed control history remains in Matrix. Terminal UI slots for
roots removed from configuration can be retired by this adapter while uncertain
slots remain protected; reaching the eight-slot bound requires inspecting the
retained original operator outcome before admitting another root. No snapshot,
per-click archive, periodic reader or background task is installed. An uncertain
slot is not proof of a stopped process or permission to resend the control.
Publishing/deploying these source APIs with no configured binding leaves them
disabled. Actual selected authority, receiving operation and human device use
must be recorded separately.


### Shared browser access recovery

A rejected shared-session GET rechecks the existing Home identity once and repeats
only that read when identity remains valid. A second resource rejection is an
unavailable observation, not a global sign-out. POSTs never repeat: accepted or
uncertain input retains its original outcome. After actual access rejection, the
client can restore current access without a page reload; returning to the tab,
coming online or the explicit Sign in button rechecks the same remembered session.
Only the existing shared sign-in client can initiate login when that check fails.
Malformed identity-service responses return503, not a fabricated expired session.
No new identity store, token refresh mechanism, capture reopening or work replay.


## Archiving and restoring sessions (#1561)

Archive hides a session from the default lists while keeping everything. It
deletes nothing: the session row and its id, turns, the native binding
(`codex_thread_id` and harness bindings), history and the workspace folder
stay. Restore makes the session visible again exactly as it was. Archive and
restore change Gateway state only. They make no Telegram call (no
`closeForumTopic` or `deleteForumTopic`), so they also work with Telegram
disabled and in a private chat.

Each call applies to an exact list of sessions that the owner confirmed. There
is no wildcard and no "all deleted topics". Each item gets its own receipt:
`archived`, `already_archived`, `restored`, `not_archived` or `refused`. A
refused receipt carries a `detail`: `unknown_session`, `foreign_chat`,
`not_owned`, `entry_conversation` (the Interaction general),
`invalid_thread`, `open_request` or `unsettled_work`. Running, queued or uncertain work
must be reconciled before archiving. A batch commits in one transaction. The caller's
`request_id` makes it idempotent: running the same request again returns the
same receipts (`"replayed": true`) and writes nothing. Reusing a request_id
for a different selection is an error. A batch has at most 100 items, and a
75-item receipt stays far below the owner socket's reply bound.

The state is the `session_archive` table (one row per session id). The
receipts are the append-only `session_archive_receipts` journal. Both survive
a restart and are carried by continuity (contract item C2).

A topic from before the new core may keep messages that never ended, and nothing
is left that could end them.
The owner can archive that one topic and close them:

```sh
daimon-gateway --control PROFILE topics archive --chat CHAT --request-id ID \
  --close-unsettled --reason OWNER_DECISION -- THREAD
```

It closes only messages in phase `uncertain` or `retained_unsent`: they become
`cancelled`, each with the decision and the phase it was in, and the receipt
lists them (`closed_unsettled`). It claims neither delivery nor non-delivery.
Nothing is sent, also when the topic is restored. It still refuses with a busy
session, a queued or running turn, a message that is queued, submitting or
steering, a move in progress, or anything that waits for the topic: a message, or
a Stop that nobody took. It refuses too while another conversation waits for what
it asked of the topic, in either store (`open_request` in the receipt when this
one has it): archiving settles no request. Nothing can come in for the topic from
that check until the decision is written. A request that was answered gets its
receipt again, whatever waits by then. This option also counts only before
`--reason`. In a topic that moved it changes nothing of the new engine: a turn
that runs there ends and answers as always, and what the person writes there in
Telegram reaches the new engine also while the topic is archived.

Default lists omit archived sessions: controller `targets` and capabilities,
`topics list`, and the observer candidate and inventory views. A
`session_request` to an archived session is refused with "archived; restore
first". The canonical turn writer also refuses archived
sessions, including an admission racing the archive transaction.

### Owner control (local owner socket only)

```
telecodex --control CONFIG topics archive --chat CHAT --request-id ID --reason TEXT [--] THREAD [THREAD...]
telecodex --control CONFIG topics restore --chat CHAT --request-id ID [--reason TEXT] [--] THREAD [THREAD...]
telecodex --control CONFIG topics archived [--chat CHAT]
```

THREAD is an exact topic thread id (`7` or `t7`; `0` is a chat without
topics). Without `--`, the trailing thread ids end the reason. The owner may
select in their private chat and in the Interaction chat. The paired Telegram
route refuses these controls.

```json
{"schema":"telecodex.session-archive/v1","request_id":"cleanup-2026-12-14","action":"archive",
 "chat_id":-1001,"replayed":false,"telegram":"not_called","receipts":[
 {"chat_id":-1001,"thread_id":7,"session_id":41,"outcome":"archived","at":"2026-12-14T09:00:00Z"},
 {"chat_id":-1001,"thread_id":9,"session_id":44,"outcome":"refused","detail":"not_owned","at":"2026-12-14T09:00:00Z"}]}
```

### Telegram deletion evidence

When Telegram answers `TOPIC_ID_INVALID` or "message thread not found" while
the Gateway renames or probes a topic, or sends status or help into it, the
Gateway records the topic catalog lifecycle `deleted`. It keeps the session
row and does not archive it. `topics list` shows `lifecycle: "deleted"` and
`offer_archive: true`. Archiving that topic is still the owner's exact choice.
