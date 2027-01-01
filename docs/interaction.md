# Integrating conversation controller

Product direction: [full roadmap and current continuous-voice plan](interaction-roadmap.md).

**Fundamental invariant:** a paired human original is the signal. Gateway retains
it, restores the receiver, verifies incorporation and projects the reply without
the human resending, asking or restarting anything. See
[Human original delivery](human-original-delivery.md).
Current execution: [DaimonApp issues](https://github.com/AlterMundi/DaimonApp/issues) and the [DaimonGateway milestone](https://github.com/AlterMundi/daimon-matrix/milestone/8).

The selected topic shows recent replies that a persistent Claude console
published outside a Gateway turn, as well as ordinary turn responses. The reader
uses the retained topic publications and checks the current conversation
generation and native thread. Console replies may appear without a message
time because their publication record only identifies the anchoring turn.

When an owned topic moves from Codex to a portable harness, its topic history
includes completed exchanges bound to the selected Codex predecessor. The
previous exchanges retain their harness provenance and page before the current
harness's replies. The reader uses the retained human original and confirmed
turn result, with the topic, owner, and native thread checked together.

When saved messages waiting for delivery would fill the first screen, opening
a topic positions the history at its latest retained answer. The pending
messages are still below it.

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

### Create from a direct Telegram request relayed to General

When `create.relayed_original` is `accepted-first-hop/v1`, General can
inspect and create from the exact Telegram `input_ref` in a pending,
accepted first-hop handoff from the original topic. The stored human origin
and text are used for the new instruction. The relay remains attributed to
the calling session. Unrelated updates and nested or withdrawn handoffs
do not grant creation authority.

Use `creation_status` before attempting creation. A missing intent only
reports the current journal state. The same original can reserve one
intent. A reserved intent binds its exact relay and rechecks it before
submission and enrollment. If a topic outcome is uncertain, inspect the
existing intent and keep the existing recovery rules.

A later human title is a separate original. Verify that choice at its source
before setting `name` on the existing creation request. The intent retains
`input_ref` as its creation authority and records `name` as the caller's
selection. It does not link a second original or treat `reason` as human text.
Use the same creation reference when inspecting an attempt.

### Create an empty topic with a selected worker

When `create.empty_profile` advertises `owner-selected-worker/v4`, submit
the exact human original, title and reason, an empty `context_selectors`
list, and an `empty_profile` selecting an installed direct worker.
For Codex, Gateway allocates a permanent topic workspace. Omit both model
fields for the receiving defaults, or supply an exact model and effort from
the signed-in Codex catalog. The older v3 capability lacks Codex selection.
For Antigravity, include the exact configured `model` and `effort`. For
Claude, Goose, Muse, Qwen and MiniMax, specify only `harness`. Their
owner-installed profiles select the account and model. Any integrating
conversation can select any harness, whichever harness serves it. The schema
names every harness Gateway supports. `create.empty_profile_harnesses` in
the capabilities lists the ones this host can create, with the exact
Antigravity model and effort. A harness without an owner-configured direct
worker is refused with `empty_profile_harness_unconfigured` before any
intent. Claude requires a direct worker with
a paired subscription profile. The older `owner-selected-worker/v2` does
not support Claude. Upgrade Gateway and its Claude worker together before
using the new selection. The older `owner-selected-antigravity/v1`
capability supports only the explicit Antigravity selection.

Gateway verifies the workspace and enrolls the binding before releasing
input. It retains the creation original for attribution and opens no
native session. A later user input starts the selected worker. If the
binding's workspace or the required worker selection no longer matches,
recover it through the existing owner controls before submitting work.
Creation and uncertain receipts retain the same recovery controls.

The authenticated local owner can use `--control CONFIG creation empty JSON`
with the same empty-profile request fields. With no source topic specified,
the command requires an exact Telegram original delivered through an accepted
first-hop handoff to the current integrating conversation. To select a directly
incorporated Telegram original from an owned topic in the same forum, also
supply its numeric `origin_topic`. Gateway verifies the original's native
receipt, current binding and holds. A routed Claude root can prove
acceptance from its exact retained instruction and native turn. This path
requires an authenticated direct Telegram original and rejects forwards,
session-authored handoffs, withdrawn originals and superseded topic bindings.
A failed answer can still have a verified input receipt. The current integrating entry stays the
owner of the new topic. Both paths use the same creation journal and reserve
one creation per original. Neither can import observer context or send the
original to the new topic. Use `--control CONFIG creation status-original UPDATE`
to look up the exact intent before recovering an uncertain call.

## Default harness for new topics

A body whose conversations all run on Claude selects the same harness for the
topics a human opens later:

```toml
[interaction]
new_topic_harness = "claude"   # omitted or "codex" keeps Codex
```

`claude` requires an interaction-direct `claude_foreground`; validation
refuses any other harness or a missing worker. The key is read at startup.
After that one restart, each new topic needs no Gateway restart, no
`interaction.targets` entry and no `topics.json` edit.

A topic is new when Gateway first creates its session after the selection.
That covers a forum topic the human opens in Telegram (its creation event or,
if that was missed, its first message), `/topic`, and a controller `create`
without an `empty_profile`. Gateway records the harness with the new session,
in the same transaction, so the choice is frozen per topic. Removing the key
later moves no recorded topic, and a topic Gateway had already seen keeps its
harness. The recorded topic is an owned target on that harness: it is
selectable like an enrolled topic and every route resolves it to the Claude
worker.

Explicit choices still win:

- a topic listed in `interaction.targets` or `interaction.arbiter_topics` is
  never defaulted;
- a controller `create` with an `empty_profile` harness keeps that harness,
  `codex` included;
- a native `/fork`, a `/fork` handoff and `/merge --new` carry Codex context
  into the new topic, so they keep it on Codex.

The choice is quota-aware. When the default for a new topic (the selected
harness, or Codex without the key) is exhausted in `provider_exhaustion` at
the moment Gateway first sees the topic, Gateway chooses another available,
non-exhausted harness instead: Claude, when its interaction-direct
`claude_foreground` is configured, or Codex (no record). This also applies
with the key omitted. When nothing else is available the default stands. The
choice is frozen like any other: the topic does not move back when the default
regains quota, and existing topics never move.

Beyond that first choice there is no cross-provider fallback: an exhausted
original is never moved to another harness (docs/provider-quota.md). Gateway
refuses to start when a recorded topic's harness no longer has its
interaction-direct worker, instead of running that topic on Codex.

A defaulted forum topic starts in its own conversation folder under
`interaction.topic_workspace_root` (`<title>--<chat>-<thread>`), like
`/topic` and controller creation. The folder is allocated before the topic's
first work, only while the topic has no turn and no native session. Without a
managed root, or if the folder cannot be allocated, the topic stays in the
receiving defaults directory and still works.

On its first turn the Claude worker selects a console for the topic from the
owner profile's `consoleDefault` template (see
[the Claude adapter](../adapters/claude/README.md#default-console-for-new-claude-topics)):
the template's `codeMode`, its shared account pool, the topic's folder as the
workspace and the forwarder for the topic's chat and thread. Without
`consoleDefault` the topic runs on the Claude SDK worker.

`topic_harness_migration.py inventory` reports a recorded topic as
`other-harness` with the evidence `new_topic_harness=claude`.

## DaimonGateway and TeleDaimon boundary

DaimonGateway owns the authenticated owner socket, canonical originals,
session routing, one writer per native turn, pending work, recovery and
canonical results. Native harness adapters own execution and report the
session identity, submission outcome and controls they actually support.
Matrix authenticates bodies and records their authorized communication.
Gateway selects the execution adapter for new work. Existing work keeps its
recorded harness and native session.

### Select a new adapter package for future turns

A portable worker whose wire contract is unchanged can be updated independently
of the Gateway executable. Install `scripts/selected_worker.py` at an owner-managed
stable location and configure the engine's existing `worker_command` as:

```text
PYTHON SELECTED_WORKER SELECTOR INTERPRETER RELATIVE_ENTRY [WORKER_ARGS...]
```

Use absolute paths for the launcher, selector and interpreter. Prepare a complete
package in a sibling version directory of the selector. Package the selected
entry with its shared relative modules. For an in-tree adapter, archive the
`adapters/` tree from its exact Git revision. Keep the release directory
immutable while selected or in use. Pin the worker and preflight commands
to the same selector, interpreter, entry and profile. Activate the candidate
with the same launcher's selection command:

```text
PYTHON SELECTED_WORKER --activate SELECTOR CURRENT_RELEASE NEW_RELEASE INTERPRETER RELATIVE_ENTRY [PREFLIGHT_ARGS...]
```

Use sibling directory names for the releases. This command runs the candidate
preflight while holding the selection lock and atomically replaces the symlink
if the preflight passes and the expected selection still matches. Future worker
processes use the new package.
An existing worker has already resolved its entry to the previous package and
keeps that version, including its relative imports and files. Roll back by
reselecting the previous package. Retain it until its last worker exits.

Use this path for Claude console collector fixes and other adapter-only
changes. Check the serving Gateway PID and the old worker's pinned package
across selection, then verify a new worker resolves to the selected package.
A selector change leaves existing attempts on their original workers. Recover
an already accepted attempt through its retained receipt and native session.
Reserve Gateway binary replacement for changes to the Gateway itself.

If a retired Claude console collector lost its final outcome, the local
owner can run `input recover-claude-console INSTRUCTION` for the exact
uncertain original. Gateway verifies the retired broker's journal, signed
body, logical generation, original marker and the native reply's linked
terminal records. It adopts only a committed original with no brokered
corrections and stores the result through ordinary publication and return
writers. Recovery does not start Claude or resubmit the original. A repeat
reads the same settlement. Recover subsequent definitively unsent Telegram
originals with `input recover-retained-telegram INSTRUCTION`; that operation
pins the just-reconciled native session and respects the ingress epoch.

If the resident broker recorded a clean, completed Claude console outcome but
the Gateway still shows its accepted original as uncertain and its turn as
running, the local owner can run `input recover-closed-claude-resident
INSTRUCTION`. It verifies the exact attempt, prior and effective native
session, controller call and reply pairs, and accepted steering receipts before
using the ordinary result writer. It does not restart Claude, submit anything,
or infer success from a missing receipt. Check the reply's actual delivery
receipt, then recover any distinct, definitively unsent originals in order.

If a retired Claude console completed an earlier reply but left its last
accepted correction unanswered, the local owner can run
`input reconcile-claude-console INSTRUCTION` for that exact correction. Gateway
requires matching broker and native transcript receipts on the current logical
generation and an idle receiver without a newer bound turn. It records the reply
as unconfirmed and releases only that attempt's resume fence. Neither the
original nor the correction is submitted again. The next admitted input can
resume the same Claude session with its retained transcript.

If a Claude console worker exited after preparation and its broker never
recorded any release decision, the local owner can use
`input recover-unreleased-claude-console INSTRUCTION` for the exact direct
Telegram original. Gateway requires a terminal, matching broker journal with
no second input and no native acceptance receipt. It keeps that failed attempt
and uses the ordinary same-session recovery writer to submit the original once.

If a Claude permission prompt blocks the composer, the adapter leaves the
original queued before release. For an older worker that already tried to
write a draft, `input reconcile-claude-console-draft INSTRUCTION` requires
the exact retired broker journal to show that the worker stopped before
pressing Enter, with no native acceptance or additional writes. Reconcile
the affected originals before recovering them in their original order.

When a retired Claude console command closed while its only correction was
still being incorporated, the local owner can use
`input recover-claude-console-correction INSTRUCTION`. The broker must
identify the exact correction and the native transcript must link its user
record to the final answer and Stop receipt. The original command reply
remains retained. Gateway settles and publishes the correction's actual
answer through its ordinary result writer and clears the matching fence.

For a Gateway binary replacement, the owner socket can arm
`rollout begin UUID` before checking active resident workers.
`rollout status UUID` reports how many routed portable turns still lack their
resident binding. `ready` is the preflight check for a continuity-preserving replacement. The fence
retains new portable originals before native preparation and keeps SQLite
available to existing workers and the old collector. The successor requeues
the confirmed unsent originals under their retained binding and epoch,
including portable session handoffs already queued before replacement.
Steering and the receipt paths of existing turns stay available.
If the replacement is abandoned, `rollout cancel UUID` releases the matching
fence. A fence applies only to its writer and expires after three minutes.

This first configuration change uses the existing Gateway release procedure.
The launcher is an adapter-package selector. Replacing the Gateway executable
with portable workers active still requires independent worker supervision
and receipt reattachment ([#1199](https://github.com/AlterMundi/DaimonApp/issues/1199)).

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

### Telecodex retirement roadmap

The work topic is now named DaimonGateway and covers both DaimonGateway and
TeleDaimon. The named components already serve the split Telegram path. Track
the remaining native receiver and compatibility entry points in the existing
issues before retiring the executable.

1. **Finish the component split.** DaimonGateway owns logical topics, native
   execution and continuation, the canonical journal, goals, coordination and
   owner controls. TeleDaimon owns Telegram credentials, polling and presentation
   through Gateway's supported client contract. Move remaining direct Bot API
   callers, including Activity status and topic markers, behind TeleDaimon.
   Verify web Conversation without Telegram available and verify Telegram
   against the same Gateway state. [DaimonApp #452](https://github.com/AlterMundi/DaimonApp/issues/452)
2. **Remove implicit Codex selection and dependencies from shared paths.**
   Inventory shared startup, ingress, history, steering, goals, coordination and
   recovery for Codex-only assumptions. Route common operations through the
   selected harness binding. If a native operation is unavailable, report the
   capability gap without starting Codex. Keep Codex-specific behavior in its
   adapter. Qualify the common lifecycle with Codex and with at least one
   supported non-Codex harness in an installation with Codex absent. Track
   remaining capability differences per harness in the
   [coverage inventory](../adapters/acp/gateway-coverage.md).
   [Matrix #497](https://github.com/AlterMundi/daimon-matrix/issues/497)
3. **Migrate the remaining installations and verify continuity.** Use the
   no-interruption update procedure. Compare logical topics, native session IDs,
   live turns, goals and accounting, outstanding requests and results, uncertain
   effects, and Telegram cursor and projection receipts before and after. Verify
   the live clients and retain the exact predecessor for rollback. Preserve the
   existing journal and never replay an uncertain effect to prove readiness.
   [DaimonApp #1199](https://github.com/AlterMundi/DaimonApp/issues/1199)
4. **Retire the legacy runtime once the named components cover its maintained
   responsibilities.** Verify that services, operator entry points and supported
   rollback routes have a compatible successor, then remove the legacy executable
   from active selection and packaging. Retain the migration instructions, MIT
   attribution and Telecodex provenance.

### Logical conversations and native execution

Use the existing Gateway conversation ID to identify the owned conversation.
An execution binding separately reports its harness, current native session
if established, and conversation revision. Native IDs are opaque within the
selected harness. A local conversation exists before a native session does.
For Codex, the compatibility reader derives the binding from the existing
session and generation records. The Observer and live controller check the
same ownership and binding. An old thread retained while a conversation is
reset remains historical evidence without conferring execution authority.

Routed instructions retain their selected destination execution in the same
journal as the original plan. A retry observes that exact plan. A queued
instruction cannot follow a replaced native session or changed generation,
even when a replacement later reuses the same opaque native ID. A first native
session can materialize in the same generation. The local turn checks the
selection when it is created, and established Codex turns keep their normal
generation checks through native release. Historical instructions without this
selection retain their existing transport behavior. If a rollout needs to restore a writer
that predates target affinity, keep the upgraded instruction writer until
unresolved pinned routes have settled or been retained outside the dispatch
queue. The older writer cannot enforce the pinned destination.

Controller handlers receive a Gateway tool invocation, with the harness,
native session and native turn supplied by the receiving adapter. A tool's
arguments cannot replace those coordinates. Match the owned execution before
applying the existing operation-specific checks. Codex still correlates and
deduplicates the native call and encodes the result in its own wire format.
The existing owner-socket controller keeps its compatible response format.

The existing turn record stores its harness and pins the logical generation
at local admission. The adapter checks the same generation before exposing input. The live controller and Codex collector
check that affinity even if a later session reuses the same opaque thread ID.
Legacy turn records without a pinned generation keep their existing exact
native correlation. Receipt and history reads still identify the original
turn.

The compatibility reader does not change routing or create a new native
workspace. Subsequent adapters should feed the same Gateway binding and attempt
lifecycle. Keep API projections and recovery keyed to the original execution
when a new harness is selected for future work. Follow the
[first-class harness contract](https://github.com/AlterMundi/daimon-matrix/issues/497#issuecomment-7182907326)
for common dispatch, Observer and controller acceptance.

### First-class harnesses in one Gateway

The integrating role belongs to an owned Gateway conversation. Future turns
select a receiving harness independently for each conversation. The Gateway
retains each attempt against its original harness and conversation generation.
A harness change for future turns leaves historical originals, native sessions,
results, uncertain effects and goal accounting attributable to their source.
Interaction and TeleDaimon are alternative ingress surfaces. Explicit Matrix
messaging retains its own signed identity and receipts. A direct human turn
carries the authenticated human actor to the selected adapter.

#### Continuity when the selected harness changes

The logical topic remains the owner of its workspace, repository bindings,
project checkpoint, canonical conversation, and pending work. Each execution
resolves the signed embodiment of the same being and that harness's native
session, provider credentials and local execution state. A native session ID
belongs to its harness. Returning to a harness should resume its retained
session when the binding is still valid.

The receiving contract for the first turn after a harness change is a separate
Gateway-authored continuity block before the exact current original. It tells
the receiver which harness previously served the topic, which harness is
receiving it, and whether it opened or resumed a native session. The receiver
uses that block and the topic's normal workspace and project context to
recover continuity before acting on the original.

When a previously used harness returns, resume its retained native session
and send the same block on the first turn back. Include the elapsed time
since that session's last verified topic activity, when known, and identify
the interval covered by the Observer update. The receiver already has its
older native history. It uses the new summary to learn what happened while
the other harnesses served the topic. An ordinary follow-up in the same
active harness does not repeat the handoff.

Refresh the topic's Observer summary with the retained delta from the same
owned conversation before handing it over. Pass the resulting committed
summary, its source revision and any exact supporting exchanges the receiver
needs. The summary must cover decisions, corrections, unfinished work and
uncertain effects in the observed history. Improve the Observer's source
coverage or summary when it cannot provide enough context to continue. Use
this same synthesis for the entry contract. Native compaction remains local
to the harness. If Observer has a source gap, identify the missing coverage
and retain the original; a summary cannot authorize replay or carry forward
privileges from an earlier session.

The common handoff is a target contract. Today the portable startup path
explicitly attaches a history seed and project context to qualifying Claude
turns. A topic moved from Codex to Claude with the migration tool also carries
its owner-staged continuity seed until one Claude turn that carried it
completes (see [topic-harness-migration.md](topic-harness-migration.md)). Observer's semantic refresh still reads the Codex native thread.
To serve this contract, let Observer reconcile canonical topic history and
native evidence across harnesses while retaining the source harness and
cursor for each entry. A retained Observer card alone does not establish that
the new harness received the current conversation.

| Area | Remaining Codex assumption | Shared contract |
| --- | --- | --- |
| Dispatch and routing | The current Codex native slot is stored on the session. Direct Claude admission has a specific route and the delegated-target writer expects a Codex thread. | Resolve a logical destination, pin its harness and generation before exposing the original, then use the selected adapter through the existing Gateway journal and worker. |
| Controller | The entry role is configured by conversation, but tool authorization and several original/result readers still require the entry's Codex thread. | Gateway authorizes the exact running turn and logical role. Every adapter transports the same controller operations, including authorized dispatch and goal controls, with the same original, scope and receipt checks. |
| Observer | Semantic refresh, source inspection and native goal status currently read the Codex native adapter. | Inventory and inspection read the same owner-scoped Gateway journal across harnesses. Native collectors contribute attributed evidence from their bound executions, with capability and freshness reported per source. |
| Lifecycle and goals | Several goal and live-status controls assume a Codex app-server turn and native goal API. | Preserve exact cancellation and recovery receipts. Supply equivalent continuation and control where qualified, including an explicit capability state when a native action is unavailable. Keep the existing goal accounting and original ownership across harness choices. |
| Identity, memory and resources | The Claude worker can mount selected resources, while Codex receives its operating context through its existing installation. | Resolve the signed body, approved shared DMK, skills, configuration and resource grants for each execution. Exercise actual reads and authorized writes through each receiving harness. The authenticated human identity comes from Gateway ingress, independently of the provider account. |

The existing portfolio inventory and inspection expose the latest retained
Gateway attempt per harness in each enrolled, owned conversation, with its
generation and attempt phase. This evidence comes from the same snapshot as
the rest of the card. It does not start an observer job, query a provider, or
turn retained activity into a native goal or liveness claim.

For a direct Claude turn in the configured integrating conversation, the
native SDK catalog includes the shared `interaction_controller` tool. Install
the selected Claude Agent SDK with its declared Zod 4 peer beside the SDK
module. The worker broker uses the existing private turn pipes. Gateway exposes
the tool for the selected role and verifies the original durable exposure,
owner, harness, generation and native session before applying its common
controller handlers. Start with `capabilities` to see the operations actually
implemented for the running adapter. A signed Matrix-only foreground worker
uses its own existing Matrix catalog and cannot acquire a Gateway controller
from its message text.

The direct integrating turn can inspect its retained human original through
`inputs` and route that exact reference through `dispatch`. The existing planner
atomically binds the original to the selected owned targets before native
delivery. It uses the captured text and actor, and an identical plan retry
reads the retained outcome. After admission the worker owns its execution and
its attributed result. The integrating turn reads visible returns through the
existing `conversation` and `conversation_part` readers. Selection of a different
original, a rebind or an admission fence cannot extend this turn's authority.

Routed Claude turns keep separate continuation candidates for their effective
authorization scopes, including their controller grant. Older privileged
transcripts without that distinction remain retained for explicit recovery. A turn resumes only the candidate that matches its
current scope and authenticated being, embodiment and incarnation. A change
to the signed roster alone preserves that incarnation's native history.
A Matrix body that answers its body status with another identity or a failed
integrity still stops the turn. One that does not answer within the host
deadline, or whose host command cannot start, does not keep the daimon from
answering its human: the general delivery, portable or routed turn proceeds
with the body Matrix last authenticated for that exact being and embodiment
(retained on an exposed turn), the Gateway logs a warning, and the turn's
Matrix tools are unavailable until Matrix answers again. Without such a
retained body the turn fails as before. A
known quota rejection before work leaves the last completed candidate usable.
Conversation shows the retained usage limit beside the original even when the
message was sent through Telegram. The reset is shown only when available
from the provider. If Claude emits a typed weekly rejection without structured
reset data, its synthetic UTC notice can supply a future time on the same UTC
date. A past clock time without a date leaves the reset time unknown.
An uncertain turn or a missing resume target protects the affected history
from implicit replay. If the current session cannot be resumed, an exact retained
paired original from the preceding interrupted Claude turn can accompany the
last completed exchanges as historical context. The context marks the interruption
and carries no authority to replay the original or repeat unresolved work.
A definitively rejected quota attempt that never reached native admission
does not hide the preceding interrupted original. An intervening completed or
uncertain turn still ends that predecessor search. A terminal quota refusal
can retain the same native binding for a later original when Claude echoed the
exact input, showed no work and submitted no steers. This receipt preserves the
prior input outcome and does not schedule or replay it.
If Gateway cannot recover a required quoted answer or
cannot replace a missing session with its bounded context, it retains the
original without submitting it. Conversation shows the reason on that route.
Telegram reports it on the original message. An unmatched textless reference
from the selected bot in a direct Telegram topic can still use bounded recent
history from that topic when Claude opens a new native session. Gateway keeps
that history as background, separate from exact quoted answers.
Session-authored dependencies use the parent admission
epoch and remain attributed when routed into a Claude topic. Other portable
harnesses require a separately qualified dependency return contract.

An owner can set the harness on an explicit target to Claude, Goose or
Antigravity and enable direct routing on that harness's configured foreground
worker. Gateway retains the harness and signed body on the target instruction
and uses the existing queue and result journal. The direct routed entry
accepts retained local conversation text.
The configured Claude worker can use host tools when the original retains
paired web authentication from capture. A Companion original and earlier
originals without recorded actor authority retain the scoped catalog,
including on retry. A fresh retry of known-unsent paired Claude work requires
paired authentication. The paired submit and retry commands run on the local
owner socket. The controller follows the conversation's role and is
independent of the selected harness. A paired Claude worker receives its
local-session catalog after Gateway records the native submission. It can
inspect its current original and request work from an owned topic or from
`general`, the same-being conversation on this Gateway. Gateway attributes
the request to the worker, applies the original's dependency limit, and
retains the result through the existing local return journal. The wider
integrating catalog remains attached to the integrating conversation.

A paired Telegram original from the integrating conversation can also be
routed to an owned portable topic. Gateway verifies its retained native
acceptance and existing source identity. Following a Gateway restart, an
exact native input receipt for the original entry can establish acceptance
even while its native outcome is unconfirmed. Routing does not resubmit the
entry turn. Telegram `/status` in an owner-selected portable topic reads
the worker and waiting-message state from the canonical journal.

In a paired Claude Telegram topic, an explicitly typed `/goal` is sent to the
selected native session through the existing turn journal. A condition uses
Claude's native goal loop and `/goal clear` clears that session's goal.
Gateway recognizes Claude's clear aliases without regard to letter case, so
they can still address the selected writer after a previous uncertain result.
The Gateway handles paired `/goal pause` and `/goal resume` through its
[Claude goal control path](goal-service.md#live-claude-console-control).
A forwarded payload carries no authority for native commands. Only a paired
direct input or the scoped goal operation can select a native goal command.
The worker first checks that its selected SDK session advertises the command.
Gateway does not publish a Codex goal snapshot or apply an old Codex intent for a topic
currently assigned to Claude. The shared goal controller still needs a
portable goal binding for inspection and delegated mutations from other
conversations.

### A session manages its own goal

Every session can set, update, pause, resume, complete, clear or read its own
goal at any time during its turn, in any topic and harness, without the human
typing `/goal` (Nicolas, 538ccb72). It uses the `session_goal` tool, which
Gateway exposes beside `interaction_controller` in the Claude SDK, Claude
Code Mode and console, agy and Qwen/MiniMax MCP configurations. A Codex session
calls `interaction_controller` with operation `session_goal`: Codex persists
its dynamic tool set when the thread is created. Arguments:

- `action`: `set`, `status`, `pause`, `resume`, `complete` or `clear`.
- `condition`: required for `set` and rejected otherwise. At most 4,000
  characters.
- `selector`: optional stable selector such as `t123`, or `general`.
  Defaults to the calling topic. Another topic must be an enrolled topic of
  the same paired human, through the existing owner-scoped controller.

Gateway applies the change through the selected topic's own harness:

| Target | Effect |
| --- | --- |
| Claude (SDK, Code Mode, console) | The native `/goal <condition>`, `/goal pause`, `/goal resume` or `/goal clear` is admitted as a session-authored instruction to that topic. It reaches Claude as a typed single-line command (the #1293 path, never a bracketed paste) at the topic's next turn boundary. An idle topic receives it immediately. `complete` clears the goal, because Claude has no native completion. |
| Codex | The topic's native thread goal. A running turn receives it as a steer. |
| Antigravity, Muse, Goose, Qwen, MiniMax | The Gateway goal loop continues the topic after each completed turn until the goal is complete, paused or cleared. |

The current turn's own instruction anchors the change. A session can change its
own goal regardless of how its turn started, including a result or heartbeat
turn. A repeated identical call in the same turn returns its retained
admission without a second command.

Muse, the Antigravity SDK worker and Goose have no outbound controller. Their
session ends its reply with one final line `/goal <condition>`, `/goal pause`,
`/goal resume`, `/goal complete` or `/goal clear`. Gateway removes that line
from the delivered reply and applies it to the same topic through the goal loop.

Each change is attributed to the being. Gateway posts a short line in the
target topic, such as "Goal set by CompAII: …", with "(from …)" when another
topic made the change. `/status` shows the last change and its author. The
optional `[interaction] daimon_name` setting supplies the name. It defaults to
"Daimon", as the dashboard does. The human's own `/goal` always overrides the
session's change, and `/status` then names the human. Paused or blocked goals
remain unchanged until a session explicitly changes its own goal. No global
Stop or automatic resume is added, and uncertain inputs are never replayed.
Consult-only arbiter topics refuse goals from every surface.

### Open agreements and the project work record

The optional `[interaction.work_record]` setting names a project work record
(daimon-matrix `specs/work-record.md`): `root` (the record used when a
topic's folder has no `record/project.json` of its own at or above it),
`command` (for example `["python3", "<path>/work_record.py"]`) and an
optional `timeout_seconds` (default 5). With it, Gateway:

- adds `open_agreements` to every `session_request` and `dispatch` reply:
  the target project's open items, in progress first, at most twelve lines of
  `<alias> [<state>] <title>`, grouped by record;
- puts the same list at the top of a receiving topic's handoff turn as
  attributed context;
- offers `record_add` (`title`, optional `paths`, optional
  `parent_instruction`), which records an explicit agreement as an item and
  commits it with one `work_record.py new --commit` call.

The list is read at most once a minute per record. A record that cannot be
read shows nothing and never blocks or delays a request beyond the timeout.
Nothing is gated: commits cite agreed items with a `Record: <alias>` trailer,
checked before push by `work_record.py refs --pre-push` only when a commit
changes files an open item names in `paths`.

Gateway reserves a reply to an accepted direct Telegram message from the same
Claude exchange even if the worker declares coverage only for earlier work.
Declared coverage and completion stay intact. An existing public delivery to
that topic takes precedence, including its notice if a pending correction
withholds the answer. Private attributed turns keep their own audience.

The Goose and Antigravity proof profiles expose signed status and the
owner-selected DMK read. Their observed adapters open a fresh native session
for each admitted attempt. Gateway retains conversation and attempt history.
These workers receive the attributed input and return ordinary answer text.
Gateway associates the answer with the retained instruction. The worker does
not need to generate the result declaration used by continuing work sessions.
Claude additionally supports resuming its prior native session under the same
body and catalog scope. Existing Codex threads remain distinct from portable
native sessions. Changing a target's configured harness or body leaves prior
instructions attached to their recorded destination.

An Antigravity topic created with an owner-selected profile resolves that profile
for automatic dependency returns too. Progress and completed results remain
attributed context and may resume only the requesting native session, within
its recorded workspace, body and current topic generation. A retained internal
result must not produce a notice saying that the original human message was
never submitted.

### Qualify a newly provisioned embodiment

Run the same receiving checks for each selected harness. Use a disposable
test topic and synthetic content, and record the effective adapter version
and observed outcome by capability:

- Verify the signed body and paired human, the loaded body and repository
  guidance, and the selected skill revisions. Exercise the actual shared DMK
  and tool grants.
- Submit a direct topic message and then an original from the integrating
  conversation. Check where each canonical reply lands, including Telegram when
  selected. Exercise attributed progress separately from the final answer.
- Where the adapter exposes the controller, use its named target catalog and
  stable selectors to send one ordinary cross-topic request from a human
  original. Verify admission and the correlated return, including an immutable
  retry. Internal dependencies and explicitly selected topic publications keep
  their respective audiences.
- Where the adapter supports continuation, resume the same native session after
  an ordinary orientation or skill update and verify access to a known prior
  fact. Record any fresh-only limit as an adapter capability gap.

These checks use the provisioned body and its own grants. An existing Claude
session or a passing Gateway-only fixture cannot qualify another body or
harness. Keep unsupported operations visible in the adapter's reported
capabilities.

Deploy the Gateway that supports ordinary paired submit and retry before
updating the dashboard writer that uses those commands.

Gateway records exposure before releasing the SDK prompt. The observed
native result, acceptance, and canonical return reservations commit
together. Interrupted preparation stays unsent. A lost outcome after
exposure remains uncertain across restart and inspection. The conversation
reader and target history use the retained result and request IDs.

Qualify a mixed set of conversations with one harness on the integrating role
and another on a worker. Inspect the worker, dispatch an existing retained
human original, observe the useful attributed result, then repeat with the roles
on different harnesses. Include authorization, cancellation and restart. A
private Matrix exchange or a working provider reply establishes its own
acceptance and leaves those mixed-harness checks open.

### Qualify a private Matrix foreground route

Select a signed sibling body and the approved model account or local provider
in the existing Gateway profile. Configure `interaction.claude_foreground`,
`interaction.goose_foreground` or `interaction.antigravity_foreground`
with its authenticated Matrix transport and worker command. The sender and
receiver must select the same private sibling conversation. Keep the provider
credential and any approved memory selection in the receiving worker's
private configuration.

Select one authorized, retained original with `event_id`, `author`,
`thread_id` and its retained `cursor` if available. The owner command
`daimon-gateway --control CONFIG matrix ENGINE run SELECTION_JSON` reads
that original from Matrix. The worker checks the receiving identity and
effective model-facing tools before Gateway journals the exact native session
and permits provider exposure. The local owner socket is required for foreground
run and status commands. Claude's Matrix status tool checks the selected
manifest and incarnation on every read, and its terminal result must attest
the same native session. Use one bounded input with a verifiable
answer. Inspect the same original with
`daimon-gateway --control CONFIG matrix ENGINE status EVENT_ID`.
Verify the provider result and read the signed reply as the sender in the
original thread. A loopback fixture qualifies the adapter boundary. A live
acceptance also requires the actual body, approved provider and sender readback.

Use `daimon-gateway --control CONFIG matrix ENGINE interrupt EVENT_ID` to
interrupt the selected foreground worker. The command requests interruption
for that event and engine on the current Gateway. Inspect the original's
status for the outcome. A stop after provider exposure retains uncertainty
about provider work. It never resubmits the original or starts a signed return
for the interrupted worker.

After restart, use the retained event ID to read the prior outcome. A refusal
before provider exposure is a known rejection. Missing evidence after the
exposure commit stays uncertain. Keep the original and its native session
binding for reconciliation. Changing engines or submitting a new event ID
would create different work. See [Matrix #497](https://github.com/AlterMundi/daimon-matrix/issues/497)
for per-harness evidence and pending live acceptance.

## Current repair direction — human correction, 2026-10-19

The delivered pilot did not establish a coherent daily experience. The owner observed hidden progress in ordinary Telegram topics, repeated copies of shared answers and verbose relay packets. Prior completion records retain their bounded evidence but do not establish completion of the repaired product.

The current MVP is a single **web conversation** for text and two-way voice, coordinating existing native work sessions. Ordinary Telegram work topics retain their native input, commentary, answers, controls and file handling. Destination discovery and observer summaries never authorize routing interception. Only actual integrator work uses its capacity quota; the existing per-session writer still coordinates concurrent ingress.

`interaction.telegram_ingress` defaults to false. The optional Telegram adapter applies only to the explicitly configured integrating entry. Even when enabled, ordinary work topics, replies and literal selectors bypass routing. Enable it only for a human-selected integrating entry, never as a test/deployment convenience. With telegram_ingress and telegram_entry_projection selected, that one topic is another surface of the same conversation: committed app text/voice transcripts, integrator output, captured-scope worker progress and canonical results are projected without creating new input. Telegram originals remain their own messages and are not echoed again. Other work topics retain ordinary direct input. Existing per-source Telegram receipts and uncertainty prevent automatic replay; enabling the option does not backfill old messages.

The canonical portable topic journal also feeds both surfaces. An original
sent directly from Telegram to an owned portable topic is visible in its
Conversation history and in the integrating Conversation once Gateway retains
its routed input, while it can still be waiting for the harness. These views
update the same message when native acceptance is observed, before a final
answer is required. A completed
paired-human exchange begun in Conversation is projected to the selected
Telegram work topic. A completed exchange begun directly in that Telegram
topic appears as an attributed result in the integrating Conversation and,
when enabled, as an update in its Telegram topic. These copies derive from
one accepted original and one result, with separate Telegram receipts so
only answer receipts can select the canonical reply. They do not dispatch work, change the
original return binding or publish private coordination. Each Telegram
projection uses the existing publication receipts, including uncertainty
handling. Previously completed exchanges are not automatically replayed.

Independent `interaction.telegram_projection` enables attributed work-topic
copies without changing ingress. It shares canonical event/destination identity
with direct answers and retains uncertain delivery without replay; see
[work-topic projections](topic-projections.md). It starts disabled until selected
in the receiving configuration.

Acceptance must demonstrate the entire actual client/controller/native/return journey: visible input retention, attributable intermediate communication, appropriate destination or clarification, mid-work corrections, and one canonical response in the requesting conversation. Historical unresolved work must not repeatedly fan out the same answer. Worker relays include the current attributed input once. Their delivery frame identifies the receiver as the work session: destination selection/forwarding has already happened. Integrator-addressed wording in the unchanged original does not ask the worker to become a second router; the requested work and its restrictions still apply. An unclear assignment or conflicting intended destination requires clarification. Native history retains earlier messages; only later-captured related deltas accompany a delayed dispatch so an older message cannot override a newer correction. Unrelated topic inputs and repeated policy walls are not sent. Native mobile/badge and cross-body activation remain deferred.

Owning plan: [Daimon Interaction](https://github.com/AlterMundi/daimon-matrix/issues/313).
Next acceptance campaign and product sequence:
[qualification and roadmap](interaction-qualification.md). The first functional
baseline is distinct from daily-use acceptance.
Implementation: #109–#119. The controller runs inside the existing listener.
The single-body native controller and browser monitor have a qualified receiving
deployment, recorded in [#170](https://github.com/AlterMundi/telecodex/issues/170).
A deployment record establishes that receiver's selected source and observed
behavior; it does not enroll another body or certify every end-to-end scenario.

Current delivery is one body with multiple native work sessions. Cross-body
activation is deferred. Combined parallel voice acceptance is recorded in
[Integrators #4](https://github.com/AlterMundi/daimon-integrators/issues/4#issuecomment-6255807590):
physical button/Jabra input, transcription, native Alpha/Beta work, a mid-work
correction, an independent question/answer and reconnect/playback. Genuine human
routing feedback, subjective voice usability and the remaining attention
evaluation are separate from that automated acceptance.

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

### Change the backend of an existing topic

Use the paired human's request and the topic's stable selector to resolve its
owned logical session. A backend change selects where future turns run.
The topic, saved instructions, workspace, native histories, goal state and
accounting remain associated with their existing records. Each harness keeps
its own native history. Pass relevant work across harnesses through the
existing project checkpoint or attributed topic history.

1. Read the current effective harness, selected worker and account, workspace,
   target activity and native goal state. Wait for the target's active turn to
   finish. Inspect queued or unresolved originals against their existing
   execution bindings before proceeding. Keep uncertain receipts for
   reconciliation.
2. Use the receiving Gateway's scoped topic selection control if it advertises
   one. In a configuration-managed deployment, edit the existing target's
   `harness` in the profile selected by the running service. If the topic is
   currently discovered, add exactly one target for that same topic ID. For
   example, with an existing direct Claude worker configured:

   ```toml
   [[interaction.targets]]
   name = "Research"
   topic_id = 8
   harness = "claude"
   ```

   Keep the current selector for an already configured target. For a new
   configuration entry, use an eligible unique routing alias and keep the
   Telegram title. Preserve the target's current workspace, account and other
   settings unless the request changes them. Apply the profile through the
   receiving service's maintained selection procedure. If selection requires a
   listener replacement, follow [collector verification](interaction-fleet-updates.md#collector-verification-after-a-listener-replacement)
   and keep the exact identities of unrelated in-flight turns.
3. Read back the effective harness and selected worker for the same topic.
   Verify the prior native history and any existing goal/accounting snapshot
   against their original bindings. Report the next-turn selection from that
   readback. Verify actual execution separately using the first ordinary
   message on the new backend. The switch itself sends zero prompts.
4. To reverse the change, restore that topic's previous selection through the
   same writer and verify it again. Leave input, native and delivery journals
   in place. On an ambiguous apply result, inspect the effective binding and
   retained receipt before taking another action.

### Direct portable Telegram ingress

For an existing work topic, set `harness = "claude"` on its target and enable
the configured direct Claude worker. The topic keeps its logical session and
retained Codex history. New messages use Claude's native session and the
topic's saved session instructions. TeleDaimon supplies the direct-author
and forwarding observations from the Bot API poll. In an owned portable topic,
a manual forward from the paired human retains the exact text or caption and
the original sender metadata. Gateway submits those as quoted context.
Supported files use that connector's existing attachment limits. A forward
cannot authorize a native command, a controller operation or routing into a
different topic. Older adapters cannot supply discarded provenance. Use `/interaction retry <instruction>` as the paired
human to recover an exact known-unsent instruction. The general Codex
`/retry <turn>` does not replay portable work. Existing Stop controls and
`/interrupt` remain scoped to their selected operations.

For a specific legacy text forward that the old adapter journaled without
admitting, the paired owner can select `input recover-legacy-forward JSON`
on the local owner socket. Supply `chat_id`, `thread_id`, `message_id`,
`update_id` and the expected Claude `native_session`. Gateway requires the
exact same topic and latest confirmed session, and refuses evidence of a
prior dispatch. The native packet labels authorship unverified. A repeated
selection returns the existing instruction without resending it.

For a failed local Codex collection boundary whose exact native turn completed,
the local owner socket accepts `input retain-codex-final JSON` with
`local_turn`, `native_thread` and `native_turn`. Gateway reads the final from
Codex and retains it in canonical history under the existing owner and
generation. A later physical turn of the same local collection requires an
exact stored native input receipt. Any inputs with that exact receipt are
marked settled after Codex confirms completion. Duplicate observations reuse
the same item. This operation preserves the local collection outcome and
reserves no Telegram delivery.

## Durable request state

`interaction_sources` retains immutable source identity, original text, selected
logical session IDs and exact return binding. Each authorized destination gets
one `interaction_instructions` record with a monotonic sequence. An existing
source cannot be expanded to another target plan, change its text or acquire a
different return audience. Explicit multi-target admission retains separate
per-target results under the original frozen selection.

`interaction_requests` and `interaction_request_links` distinguish new requests,
amendments and contextual information. Correcting A does not suppress unrelated
B, including when both share one native turn. Status reads do not create worker
instructions. Source messages and native items remain independently inspectable.

Transport states are queued, submitting, steering, accepted, uncertain, rejected,
retained unsent and cancelled. Native evidence links the actual local execution,
thread and turn. Restart preserves accepted evidence, retains known-unsent work
and marks in-flight submissions uncertain. For portable topics, a queued Telegram
original with no native submission is eligible for automatic recovery on startup
when its original selection and admission generation still match. It keeps the
same instruction ID and order. What returns to a session that asked (an answer,
or the notice that there will be none) and was still queued is sent after the
restart on every harness, with the same checks. An uncertain submission stays
available for inspection. It is never replayed automatically.

An instruction's transport state is not a task-completion flag. Canonical native
outputs are recorded separately. Worker coverage and correction-aware publication
use these retained records independently. Operational state stays in Telecodex;
DMK provides consolidation techniques rather than becoming the transient journal.

Router capacity waits do not hold a session's ordinary native input queue. If a
direct input arrives while an older routed original is waiting for capacity, the
direct input starts its normal native execution. The older original remains
correlated and can join that execution through the existing steering mechanism.
Its delayed relay carries bounded chronology references to later direct inputs
already in native history. Those references come from the existing ingress
journal; they never create router requests or grant discovery subscribers access
to direct conversations. Preserve applicable later corrections without repeating
their actions. Historical progress cards describe an update, not a claim that
the session is still working after its final answer.

## Worker coverage

The result adapter recognizes an internal final metadata tail:

```text
Normal answer text
<daimon-result>{"requests":["request-id"],"covered":["instruction-id"],"completed":[],"deferred":[]}</daimon-result>
```

The human presentation strips this tail; the canonical native item retains the
original. `completed` is a separate declaration about selected addressed requests;
addressing a request or incorporating an instruction alone does not finish it.
This is an attributable worker declaration. The controller validates
identifiers against its admitted target/request records, then uses retained
return bindings; metadata cannot select an audience or destination. Missing or
invalid coverage remains unreported and cannot silently settle a correction.
The output reservation/transmission boundary must also recheck admitted
corrections before an unsent item is published.

## Canonical responses and requesting conversations

A native final item is one response. Several work requests addressed by that
item do not create several copies in the same requesting conversation. Its
shared delivery retains all associated request IDs, while the canonical native
claim preserves the complete reported coverage. A response is complete only
when the worker declares every associated request complete. Freshness checks at
inspection and before transmission include corrections to every association,
including a request other than the primary compatibility ID.

Only requests with an accepted input in the actual responding execution receive
a new return. Mentioning older unfinished work in cumulative coverage does not
make its earlier messages unanswered again. A contextual follow-up uses the
participating input's retained return origin when it differs from the original
work request; the model cannot choose a recipient. Distinct authorized audiences
and session-authored dependencies retain their own correlations.

The response transaction reserves every return once under the native item
identity. Re-observing the item cannot create new returns after later input
arrives. Different native items can legitimately contain identical text. Existing
publication history, uncertain attempts and source originals are preserved;
no content-string deduplication or work replay repairs earlier copies.

## Listener routing and return

The native worker is explicitly told that an interaction controller is relaying
an authenticated human input. The packet keeps controller guidance separate from
the human-authored content and carries original author and source-message
provenance. Ordinary Codex work-topic input bypasses the routing adapter. An
explicitly selected portable work topic uses the same canonical instruction
and outbox, with the direct Telegram original and its original reply route.
Relay does not impersonate a direct human
intervention, and future integrator interpretations must remain separately
attributed. Canonical worker answers also retain their own authorship.

`#Name message` or `#t7 message` in the integrating entry selects an existing
owned native conversation. Replying to an original admitted message or returned
result inherits its request and target; an explicit selector overrides that
focus. Direct text in a work topic stays with its native writer and ordinary presentation. Plain
unselected entry text enters the native integrating conversation. Its controller
tool can inspect authorized observer cards and retained originals, propose an
existing destination or a justified new session, or ask for clarification.
Deterministic explicit/reply selection remains independent of that model.

For a correction, the integrator can inspect target_inputs to discover retained
request IDs and relations before dispatching an amendment. An unresolved parent
is a reason to clarify, never to silently downgrade the correction to a new
request. Model-written interpretation does not replace the original human text.
Specialized classifiers remain evaluation candidates rather than a selected
production dependency.

An ambiguous or unknown name retains the original source without dispatch and
asks for a stable selector. Replying with that selector resolves the original
input once. `/cancel` in reply withdraws pending routing. Reply bindings preserve
the actual requesting topic and human, including after restart.

The worker control channel opens before asynchronous preparation or presentation.
Inputs already waiting before native start enter its initial packet; later inputs
use `turn/steer`. Acceptance is journaled before subsequent canonical output is
processed. Unconfirmed acceptance is retained without automatic replay. An exact
native rejection can queue the same instruction for a subsequent native turn.

Two limits of this engine, as the person sees them:

- With a Codex-served general, messages sent from the app and from Telegram at
  the same moment may reach the turn in another order than they were sent.
- A correction offered to a turn that fails before reading it stays as uncertain,
  with its notice (the app can show it as retained, not sent). It is not run
  again: whoever still wants it sends it again.

In a conversation of the new core, what a person writes from the app and from
Telegram goes in two queues, each in strict order of arrival:

- Into the running turn: what is written at the place where that turn answers
  (its surface and audience). It goes in at once, also while an earlier message
  for another place waits. Antigravity over ACP takes nothing into a running
  turn, so there everything goes in the second queue.
- Into the next turn: everything else, of both surfaces. Between turns no
  message passes an earlier one.

A message that waits is given in a turn of its place, with what came from the
person after it and was given before it, each with whether it is known to have
been read. In Telegram it shows 👀 while it
waits and ✍ once a turn has it; the app does not show yet that it waits
(#2077). `/stop` and the stop words never wait in either queue, from either
surface.

`#Name /interrupt` selects that listener-owned turn only. `/interaction` displays
transport state and instruction IDs. `/interaction cancel ID` withdraws only
known-unsent input; `/interaction retry ID` selects retained known-unsent input
for recovery. Other native controls remain available in their own conversation.
These operations do not initiate coordinated global Stop.

A topic keeps its native session when the next message arrives. The Gateway checks
the session before sending input. If the selected session cannot be resumed, the
original stays saved. An explicit `/new` rotates the topic generation and lets
the next original establish a fresh native session. Gateway keeps the history it already retained for the
topic. Send a short handoff to give the fresh session the context it needs.
For Claude, a rejected root with no native input receipt, no correction and an
earlier completed turn in the same scope can preserve that session for the next
original. This does not retry the rejected root, clear a hold, or make an
uncertain outcome safe to replay.

A Claude turn the console loop guard stopped (the worker's interrupted
outcome with reason `console_loop_guard_stopped`, its cancelled list and the
same session) is a confirmed interrupt boundary, also for a turn with no root
instruction such as a heartbeat delivery: the next turn resumes that session.

The original with the resume failure is never sent to the replacement
automatically. The Gateway logs the failed continuation reason and local turn.
Codex also supports an
explicit project-successor reservation for a missing rollout. A quota cut or an
unconfirmed outcome does not authorize a new session.

For an idle owned Claude work topic, the local owner may explicitly replace
its native session without rotating the logical conversation generation or
withdrawing pending session requests. First retain a held handoff to the
topic under the exact accepted human authorization. Use
`--control CONFIG topics renew-claude '{"topic":THREAD,"predecessor":"UUID","original":"UUID","handoff":"UUID"}'`
with that handoff and the current Claude session. The command retains the
previous session and its receipts. It starts no inference. Release the
selected handoff with `hold release UUID` and verify the new Claude session
in the worker receipt. Do not resubmit old inputs.

For a stalled direct Telegram input in a Claude topic, the local owner can
select its exact journal instruction with
`--control CONFIG input recover-retained-telegram INSTRUCTION`. Select the oldest
eligible original. The operation accepts queued and retained-unsent inputs when the
idle topic's current generation has a completed, accepted Claude session or one
with a confirmed interruption and an accepted input. A known-unsent original may
also be recovered into a running resident turn whose root has a native acceptance
receipt. It uses the existing steer path if available and otherwise waits for a
turn boundary. Both paths require the pinned native session at submission.
Inputs with native acceptance or uncertain exposure cannot be
recovered this way. Check native acceptance before selecting the next original.
Gateway now runs this recovery itself for every known-unsent paired original
(see [Human original delivery](human-original-delivery.md)); the command
remains for explicit operator use.
Queue admission and Telegram delivery have separate receipts.

The persistent Claude console uses the socket owned by its systemd unit for
both liveness checks and input. It confirms a newly visible terminal draft
before pressing Enter and requires native acceptance evidence. An idle console
that cannot confirm the draft or acceptance returns an uncertain outcome so the
owning turn can release its worker. Keep the original and inspect its native
receipt before attempting recovery. The same rules apply in Code Mode and the
ordinary console. The SDK validates an older restricted turn against its exact
account, body, workspace and instructions even when the topic and worker
directories are already the same.

When the Claude console records a provider quota refusal and its current footer
shows a scheduled retry, Gateway settles the collector as quota-limited. The
countdown's Escape shortcut does not indicate active inference. Gateway does not
arm a second submission while Claude owns the scheduled retry.

If a resident collector exits after a human original and without a result,
Gateway checks once for an exact finished native answer before releasing the
topic. A matching terminal chain can recover the reply in place, including when
the broker recorded complete controller call/reply pairs. A second native input
or incomplete evidence leaves the outcome unresolved.

A legacy Code Mode attempt can retain an uncertain reply after the console
has confirmed a targeted interruption. The local owner can run
`--control CONFIG input reconcile-claude-console-interrupt INSTRUCTION` for the
root original. Gateway requires the released resident journal to match the
same native session, its committed input, the interruption, and acceptance of
the corrections that have a native receipt. An attempted correction without
such a receipt must still be retained as uncertain. A withdrawn stop order
is settled as a control. This records the interruption and leaves the reply
unconfirmed. The next eligible original can continue in the same session.

For the ordinary Claude SDK, a retired worker can leave an accepted original
without a terminal reply. Use `input reconcile-claude-sdk-abort INSTRUCTION`
only when the resident journal proves an explicit worker abort after acceptance
of the one committed original, with no additional submissions. Gateway checks
the current ordinary worker, signed body, native scope and generation. The
original and its outcome remain uncertain. Only a different, definitely unsent
message may use the pinned session after reconciliation.

A resident turn whose worker no longer exists is settled at start (#2052).
After a host reboot the attempt's unit is gone with its broker. When systemd
reports the unit `inactive` or `failed` and nothing answers the broker's
socket, the opted-in receiver does not reattach: the same collector reads the
broker's retained journal instead, and writes nothing to the native session.

- A complete answer in the journal is delivered and the turn is `completed`,
  also when the reboot came before the broker wrote its terminal row.
- Without an answer the turn fails and the original stays `uncertain` and is
  never sent again. For Claude the same start records the terminated-writer
  boundary, so the next distinct original resumes the same native session.
- Corrections of the turn settle with it: one with a native receipt stays
  accepted, any other becomes `uncertain` and is never sent again.
- A missing journal, an answer followed by more output or by a failed exit, or
  an answer with an unanswered controller call settles nothing: the turn stays
  retained for reconciliation. So does a unit that still runs, a broker that
  still answers, or a probe that errors.

The person is told once, in their language, about each of their originals that
stays uncertain this way, and about one whose Claude turn ended `uncertain`
with `console_api_error`. The notice (`uncertain_original_notice`) is a row of
the topic publication journal, committed with the settlement: DaimonApp shows
it from that commit, and an original written in Telegram gets it there through
the journal's own sends. After a restart a notice known not sent is sent; one
whose send has an unknown outcome is not repeated.

A message to a Claude-served general has one notice in all, this one or the
one that no turn took it (`docs/silence-supervision.md`). A notice never
changes what it says. If the message was refused first and nobody had reserved
that notice to send it, it is retired and this one is written in its place, in
the same transaction. If the first was sent, no second follows: the person was
already told to look at that message. If its send stayed uncertain, no second
follows either: the person may not have received it, and it is seen in the app
like any uncertain send and is not repeated. If the owner proves later that the
session never received the message, this notice still stands and no other is
written.

A topic's original can go on its way again after its cut, when the owner proves
that its session never received it. A notice not sent yet then waits: it is
sent if that turn is cut too, and retired if a turn takes the message. This
holds at every step of a sender: one that was refused the send keeps the notice
if the message is uncertain again when it finishes.

`input reconcile-claude-terminated-writer INSTRUCTION`
accepts the same proof (a failed turn, its unit gone and its broker's socket
dead) when the journal has no terminal row; with a live broker it still needs
the one terminal receipt.

A Claude-served general carries its automatic deliveries in a pipe worker,
not a resident one. A delivery cut by a restart stays `uncertain`, and later
deliveries are refused with `topic_native_session_unavailable` until the
owner settles it with `general settle-uncertain DELIVERY_ID EVIDENCE`
(`general deliveries` lists them). Nothing is resent; the next delivery then
continues the same native session. Refusals caused by a local fence (an
unsettled uncertain general delivery or an unresolved heartbeat execution) do
not spend a heartbeat batch's delivery attempt; a proven-unsent
(`retained_unsent`) heartbeat batch re-admits by itself (2 s, 5 s) once the
fence clears. Out of its three attempts it is retired and its originals are
offered in a fresh batch, with the back-off of its lane
([interaction-heartbeat.md](interaction-heartbeat.md)). A batch that may have
reached the model is never sent again. `heartbeat renew-window`
also works in continuous mode without refilling resources or resetting
counters, `general_delivery_capture` accepts attempt numbers past 3 for a
Claude-served general, and a failed `deliver` logs its reason. A batch that
reached the model and ended `attention_failed` or `attention_interrupted` can
be closed with `heartbeat_reported` at its exact revision; that marks the
batch and does not move the source cursors, which its close already recorded.

`general settle-uncertain` settles only the delivery. A restart after a
heartbeat delivery started its native turn (`heartbeat_native_started`) and
before its terminal was recorded also leaves an unresolved heartbeat execution
with the physical identity `claude-delivery:<turn>`. The command does not touch
that execution and a start does not clear it: Codex cannot observe it, and the
departed-owner recovery skips an execution with a physical identity. It keeps
fencing heartbeat batches after the delivery is settled, until `heartbeat
resume-lane` of the batch's lane ends it, past its bound. That order in turn does
not settle the delivery. The incident names both. Only when the delivery journal
itself had recorded that nothing was sent does the first check after the restart
end that execution as never submitted, and the batch is tried again.

When an ordinary SDK worker exited normally at a provider quota limit after
some work, use `input reconcile-claude-sdk-quota INSTRUCTION` for its root.
Gateway checks the released resident journal for the exact committed native
session and scope, a terminal quota result, and acceptance of every steer the SDK reports it
submitted. Broker writes outside that ledger retain their prior dispositions. This makes the session eligible to continue from a different original.
The earlier work and reply remain uncertain. The command performs no native
submission.

When a routed turn opens live steering or releases its writer, queued
paired originals from Telegram and Conversation are considered before
attributed session requests and returns. Each priority keeps its existing
queue order. An already submitted native operation keeps its own receipt
and may still need to reach a native tool boundary before accepting a steer.
Inside the running turn, an attributed steer also waits for earlier steers
of that turn, as described under session requests.

A typed stop order from the paired human interrupts only the running turn of
the topic it was written in, for every harness and independently of the
aggressive steering modes below. Gateway recognizes it at ingress, before
admission, with the same data lexicon (`adapters/claude/steer_lexicon.json`,
`stop` phrases only; `src/stop_phrase.rs`): one stop phrase after fillers and a
separated vocative ("pará", "Oliva, frená!"), only stop phrases each in its own
clause ("para. pará ! PARÁ !"), or a closing clause that is exactly one stop
phrase, shouted or exclaimed ("probemos si anda: PARA!!!"). Questions,
negations and prepositional uses stay ordinary messages. In a topic with a
running turn the order is the same scoped interruption as `/interrupt` there:
the Claude console sends its native interrupt key, Codex `turn/interrupt`, ACP
harnesses their cancel, and a worker without a negotiated interrupt is aborted.
The order is consumed as a control and never replayed as a prompt. The Claude
console offers its interrupt key for every committed turn. Once the turn
released its writer, Gateway confirms in that topic only what it observed:
"Paré el turno de #X (0.8 s)." when the harness confirmed the native
interruption (a cancelled turn or a confirmed routed interrupt), otherwise that
only Gateway's collector ended and the harness may still be working, or a plain
notice if the turn has not ended within ten seconds. A `stop_order_interrupt`
audit receipt keeps the turn, the writer release, the native confirmation and
the elapsed time. A topic without a
running turn receives the text as an ordinary message. In Conversation,
`#Topic pará` is that topic's scoped `/interrupt`. A stop order never reaches
another topic and never starts a global Stop.

Aggressive steering lets such a paired original reach the running turn sooner
in the resident Claude console. The owner console profile selects a mode per
input kind: `"aggressiveSteer"` for typed text (`"off" | "auto" | "on"`;
`true` means `"on"`) and `"aggressiveSteerVoice"` for voice transcriptions
(`"off" | "auto" | "on" | "reactive"`; `true` means `"reactive"`). A missing
key or `false` is `"off"`, which behaves exactly as before. Otherwise the
console offers `steerToolCancel` with `steerModes`, Gateway echoes them, and
marks a direct paired original (never an attributed request, return or Tribu
source) with `"priority":"human"` and its `"kind"` (`text` or `voice`).

A direct Telegram voice original of the paired human steers a running Claude
turn in every mode, as typed text does: once its transcript is committed, the
turn receives the machine-transcription packet (Telegram update, audio SHA-256,
then the transcript) at its next native boundary instead of waiting for the
next turn. The same holds for the Claude-served general, whose committed voice
transcript steers with its `Telegram voice clip` attribution. A spoken slash
is ordinary speech. The negotiated voice mode only adds the priority marking.
In both, the original clip is retained as a conversation file and reaches the
Claude turn with the transcript: as an `attachments` entry of a fresh turn, or
as a retained file reference after the packet of a steer
(`docs/conversation-files.md`).

The console classifies each marked message as `stop`, `urgent` or `normal`
without a model and without logic tied to a language
(`adapters/claude/steer_intent.py`). Every language lives in the data file
`adapters/claude/steer_lexicon.json` (stop, voice_stop, urgent, negation,
question and filler phrases; es, en, pt, fr, de, it, ru, ja and zh today), so a
language or phrase is added without code changes. Matching is case- and
accent-insensitive on whole words, or on substrings in scripts written without
spaces.

- A stop order is a short message whose core, after fillers and a separated
  vocative such as the being's name, is exactly one stop phrase. Questions
  never are, and negated or prepositional uses ("no pares", "para mañana",
  "don't stop") are not the core phrase, so they stay normal.
- Voice in `"reactive"` also accepts the voice_stop phrases (such as "esperá",
  "wait", "待って") and a short utterance made only of one repeated token
  ("para, para", "wait wait", "停停停") in any language.
- `!!` or a leading `!`, a high uppercase ratio among cased letters (scripts
  without case skip it), a repeated short token, or an urgent phrase anywhere
  raise urgency only.

Outcomes:

- `stop`: the console withholds the message and reports `steer_stop`. Gateway
  returns it to the queue and sends the existing explicit turn interruption,
  so the message itself starts the next turn.
- `urgent`: delivered early by cutting one safe tool call (below).
- `normal`: delivered early in `"on"` and `"reactive"`, and at the next safe
  point in `"auto"`.

An explicit interruption still takes precedence. Tone never changes the
safety decider, which then looks at the one running native tool call.
Only a foreground `Bash` command it recognizes as a wait,
an observation or a read with no file output (for example `sleep`, polling
loops of `test`/`sleep`, `gh run watch`, `tail -f`, `rg`, `git log`) is cut:
the worker sends SIGTERM (then SIGKILL after three seconds) to that call's own
process group, identified by its exact command among the native process's
children. Claude receives that call's failed result and absorbs the queued
correction in the same turn. Writes, redirections to files, git/gh mutations,
deploys, migrations, builds, command substitution, unknown commands, background
launches, in-process tools (`Read`, `Poll`, `Edit`, `REPL`, MCP, subagents)
and parallel tool calls are never cut; the correction waits for the next tool
boundary as before. At most one call is cut per waiting correction.

Each decision is diagnostics only. The worker appends the intent decision
`{steerId, kind, outcome, reason}` and each tool decision
`{toolUseId, tool, decision, reason}` to `steer-decisions.jsonl` in its console
state (rotated at 256 KiB) and reports the tool labels to Gateway as a
`steer_tool_decision` frame and stop labels with `steer_stop`, which Gateway logs under the
`daimon_gateway::steer_decider` target. Command and message text are never reported, and no
reply, draft or user surface shows the decision. The console reports
`steerSubmitted` (and, when interrupted, `cancelled`) for every correction it
wrote, so a withheld stop order or an unwritten correction returns to the queue.

A voice stop interrupts the native turn only. Spoken playback runs on the
human's device and is not reachable from Gateway; stopping it on a voice stop
is follow-up work in the device clients. Playback interruption alone never
interrupts the native turn.

During a native Claude Code Mode goal, a correction can receive its own
reply before the goal finishes. Gateway accepts the reply only for the exact
incorporated human original. The console requires a native answer explicitly
marked as a reply to that correction, plus either Claude's receipt that the same
goal continued or a successfully run follow-up tool from the same native
response. The transport marker is removed from the reply. Gateway retains it and
reserves it once through the usual Conversation and Telegram delivery paths.
The goal's eventual final reply goes to its own original, independently of
corrections that already received answers. A progress preview does not establish
a reply. The correction response does not complete the goal or earlier
attributed work.

The existing owner executions share writer coordination so actual integrator work can reach a busy native session. Ordinary starts through goal, merge and Nexus controls do not consume the integrator capacity quota. A routed
instruction joins that actual local execution; it does not wait behind an
unregistered native start. Native acceptance is matched to the individual
instruction, while a start acknowledgement accepts only its initiating input.
Definite steer rejection waits for the next physical native turn, or continues
on the same serialized worker after that execution ends. Unconfirmed acceptance
never takes this path.

Each dispatch attempt retains its captured admission generation. Preparation,
queued drainage, definite-rejection continuation and the native write boundary
recheck that generation and the existing owner/maintenance fences. Only explicit
known-unsent recovery can bind a later generation. A local admission rejection
does not interrupt the original native work. Routed steering uses the existing
frozen Nexus input perspective and revalidates its target rather than sampling
a later view or silently dropping its context.

A native control keeps its original conversation return. If routing joins that
execution later, its canonical answers need explicit valid worker coverage before
being associated with the newly routed request. Earlier answers remain in native
history; missing coverage leaves the routed input unresolved. Normal conversation
presentation retains ordinary native output and strips a structurally valid
controller metadata tail even when an older native context emits it. Questions and retained-file or
human-action notices use the actual participating source, without inventing an
original human message for the native execution.

Enrolled native presentation drains through a bounded queue outside the native
event pump. Backlog or connection loss does not imply delivery: canonical items
remain retained, and a local presentation-gap marker records a dropped queued
presentation. Control admission does not wait for that HTTP presentation. The
observer must preserve that incomplete state until reconciled from original
evidence.

A newly queued instruction that has not reached native submission after ten
seconds gets a source-linked preparation notice. The notice rechecks the
instruction phase after Telegram cooldown; an already submitted or withdrawn
input does not receive that queued-state notice. This is an observation bound,
not an expiry, cancellation or automatic retry. Active steer acceptance has its
own bounded observation and uncertainty handling.

`/interaction status OFFSET` pages over five enrolled conversations at a time.
Each card distinguishes the latest input transport state, retained result
transmission state and unresolved correction/coverage evidence. `/interaction
input ID` inspects the admitted instruction without resubmitting it.

`/interaction result ID` explicitly inspects a retained canonical answer and its
current relevance. That inspection is a new controller response; it does not
confirm or rewrite the original transmission. `/interaction deliver ID` uses
the original publication boundary only for a reservation with no prior attempted
parts. Restart restores preparation that never crossed that boundary to reserved;
an attempted transmission remains uncertain. Delivered or uncertain output is
never replayed by the recovery command. A failed output attempt produces a
separate status notice, subject to the same recipient and transport constraints.

Canonical native finals and their grouped return reservations commit in one
SQLite transaction. A failure between capture and reservation leaves neither
committed alone; repeated observations reuse their exact immutable identity.
Canonical outputs reserve one return per requesting conversation independently
from task completion, retaining every associated request. Each part rechecks corrections after Telegram cooldown and retains
its exact payload before the HTTP attempt. An obsolete answer is withheld and replaced with
a notice about its missing correction coverage; another request's result can still be delivered.
Every confirmed text part has an exact reply binding. A confirmed withholding
notice is recorded as `withheld`, distinct from delivery of the canonical answer. Missing transmission
receipts stay uncertain and are not automatically retransmitted. Worker metadata
cannot choose a return address, and presentation strips its metadata tail.

Native question publication runs outside the native event pump. Routed questions
appear in the original requesting conversation while their durable interaction
and native answer retain the actual source worker. The ordinary question UI and
explicit answer controls preserve that distinction.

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

## Derived semantic cards

`/interaction observe #Topic` reads only the selected owned native source through
the existing bounded history adapter. It freezes original completed/provisional
entries, their native turn references, source revision and changed-entry indices
before reserving one read-only synthesis. The summary describes purpose,
decisions/corrections, current work and open questions. It is an attributed
interpretation of source statements, not verified completion or new authority.

The same owned native turn also carries its scoped structured-question journal
when native text history omits the question/answer RPC. The observer sees the
request's current recorded state and any retained conversation decision, with
secret answers omitted. A recorded answer is distinct from native incorporation
or task completion; an answered question must not be summarized as unanswered.
Answer-only changes invalidate the source revision. Evidence stays attached to
its original turn and preserves native boundaries, support indices and bounded
history; missing turns do not import unrelated question records.

The retained source, summary support indices, processed boundary and expected
summary revision commit together. A concurrent or late response cannot overwrite
a newer revision. Unchanged source revisions reuse the existing card without a
synthesis call. Missing previous boundaries remain explicit continuity gaps;
truncation/window bounds are preserved. Original snapshots remain available for
rebuild and inspection rather than relying on summaries of summaries.

`/interaction summary #Topic` inspects the current binding's retained card without
native/model calls. `/interaction sources #Topic` shows bounded original support
excerpts with their entry and native source references. Native binding changes
select a separate card lineage; they never relabel an earlier source as current.

Unconfirmed synthesis emits a local warning with the retained attempt ID and a
fixed `failure_code` (for example `support_outside_source`, `invalid_json` or
`timeout`). Unclassified failures use `other_refresh_failure`; this label does
not establish a provider or source diagnosis. Raw native errors and private
source/summary text are not included in this warning.

Synthesis requests constrain support selection to at most six zero-based indices
within the supplied original-entry array, including the array's current upper
bound in the structured output schema. The prompt distinguishes these positions
from native turn identifiers. Receiver validation remains in place; a
nonconforming result is retained as unconfirmed rather than published as a card.

Interrupted/uncertain synthesis attempts remain retained across restart. Merely
asking to observe again does not replay them; `/interaction observe #Topic
--retry` explicitly selects a new attempt while preserving the old record. Source
workers are never resumed, steered or interrupted by observation. Only the
read-only synthesis uses a separate ephemeral context with tools disabled.

The authenticated owner-local client offers the same selected operations:
`daimon-gateway --control CONFIG observer observe '#Topic' [--retry]`,
`observer summary '#Topic'` and `observer sources '#Topic'`. Quote selectors in
shell commands. Observe acknowledges scheduling, not successful synthesis; it
does not fabricate a human message or a Telegram delivery. Operational notices
are retained as local `canonical_routing_notice` audit records. Summary and
sources return their bounded retained text directly without a model call. After
an uncertain command acknowledgment, inspect retained evidence before repeating
the operation; no automatic retry is added by this adapter.

Local canonical message, turn, input and human-question changes invalidate the
card through a counter updated in the owning transaction. The counter is captured
before the native read; the read completion time is retained separately from
synthesis commit time. Activity arriving during synthesis therefore leaves the
result visibly stale. Unchanged-source rereads update the check without another
synthesis. A restart requires native reconciliation even if the local counter
has not changed. An equal counter proves only no observed local change; external
native history remains sampled. Unsettled transport inputs are shown separately.

Original snapshots and cards survive explicit session deletion as historical
provenance; derived activity/check metadata is removed. Startup migrates the
previous session foreign keys transactionally, retaining original bytes. Current
owner and native-binding checks still control access to retained cards.

`/interaction candidates [OFFSET]` inspects five enrolled candidates per page.
Missing, locally stale, post-restart or more-than-sixty-second-old source checks
receive one bounded refresh; up to two run concurrently outside foreground
ingress. Recent locally reconciled cards require no native or model call.
Unchanged source history refreshes the check without synthesis, even if a local
transport event invalidated the prior check. A newer retained synthesis from a
different native source revision also invalidates recent-card reuse, including
external changes not seen in the local event stream. Its pending/uncertain state
stays visible until a later committed source supersedes it. Errors or uncertain attempts retain
the old evidence and unknown/stale status, without a retry loop. Each card shows
pending human items, presentation gaps and source provenance. Candidate inspection
never selects a destination or dispatches worker input.

Source-driven refresh currently runs on explicit observation/candidate queries.
Semantic routing integration remains continuing work.
Runtime quality qualification must check factual summaries separately from
successful processing and support IDs.

## Observer evidence inside the integrating dialogue

A newly created native entry thread advertises `interaction_candidates`, a
client-executed tool. The conversational model can request a bounded inventory
of all enrolled labels/current retained cards, then refresh one to five selected
sources through the same observer reconciliation path. Inventory performs no
native/model calls; source summary excerpts retain attribution, bounds, revision,
freshness and missing evidence. Refresh does not dispatch input, create a work
session or interrupt a worker. This is the observer input to later semantic
selection, not completed semantic dispatch.

An inspection of a topic currently assigned to a portable harness reports
the selected harness and its latest Gateway attempt from the owned journal.
Any retained Codex binding and semantic evidence appear separately. Goal
inspection reports unsupported when the selected harness has no connected
reader, so a parked Codex goal cannot be mistaken for the current activity.

The client validates the current native thread and active turn for each request,
suppresses duplicate request/call identities, and returns deferred results while
continuing to process events, steering and interruption. Entry ownership, allowed
human and native binding are checked before and after asynchronous source reads.
Other conversations, namespaces, unknown selectors or unsupported arguments get
a failed tool result. A late result is not sent to a different active turn.

The installed experimental protocol declares tools only on `thread/start`.
Native rollout metadata restores the tools on `thread/resume`; the client does
not replace an existing binding or send an unsupported resume override. An entry
created before this registration may lack the tool; explicit observer commands
remain available. The receiving pilot must qualify a newly created entry with
actual native tool invocation before claiming this conversational path works.
See [official App Server documentation](https://learn.chatgpt.com/docs/app-server).
Finite observer reconciliations already started by a tool can finish separately
from the integrating native turn; closing that turn does not resume or cancel
source workers or authorize another query.

## Semantic destination selection through the integrating dialogue

### Foreground routing context

The ordinary integrating native turn receives a compact metadata snapshot from
its existing receiving registry, plus the reference to the original that started
that turn. This removes capabilities/inputs/inventory round trips solely to
recover an already known original and clearly named destination. It introduces
no extra model, native thread, registry, dispatcher or persistent writer.

The snapshot is bounded to8192 JSON bytes of candidates. `complete` and `total`
distinguish truncation or unavailable metadata from an empty registry. Stable
topic selectors remain separate from untrusted display labels; neither labels
nor eligibility prove relevance, readiness or completion. Contextual/ambiguous
requests still need observer evidence or human clarification. A source reference
is scoped to the **initial** turn input: later steered messages retain their own
references and must never inherit that earlier message's routing decision.

The foreground role keeps ordinary dialogue local and routes authorized long
work to its owning session without waiting/polling for completion. It does not
create a duplicate session because one is busy, rewrite human text, change the
selected model, cancel a job or mutate a goal. All dispatches still use the
existing exact-original controller with current owner/binding/generation checks.
A stale snapshot cannot bypass those checks. Unknown controller operations still
require capability discovery; this is an input hint, not a capability grant.

`tests/semantic_routing_io.py` exercises the first provider-facing turn context,
stable named dispatch without discovery calls, a fresh subsequent input while
two workers remain active and their independent attributed returns. Synthetic
native/model peers prove wiring and lifecycle, not actual model obedience or a
latency improvement.

A bounded source qualification on28October additionally exercised the actual
selected Sol6.1/openai/medium foreground through this wrapper/controller/store:
two synthetic canonical originals, two simulated worker peers and one ordinary
internal result return. The model dispatched clearly named Alpha/Beta using the
supplied original and stable selectors, ended its foreground reply without waiting,
answered a separate local arithmetic question while both workers stayed active,
and read/incorporated Alpha's exact later result before offering it in Conversation.
Beta remained active; no repeated dispatch, workflow invention, production input,
Telegram publication or worker-model execution occurred. The three-turn test
context was observed terminal and archived, not reused for more work.

The local follow-up's submit-to-visible-final observation was2.822seconds, including
fixture HTTP/control observation. Initial dispatch plus foreground completion and
both worker admissions took15.997seconds; that combined interval is not first
response latency. These are single text observations under host load, not a
controlled baseline comparison, provider distribution, useful sound, phone/hearing
acceptance or complete stage3 delivery. Complete integrated voice/foreground
acceptance remains in [#303](https://github.com/AlterMundi/telecodex/issues/303).


New native integrating entries also declare the stable `interaction_controller`
tool. Its `capabilities` operation returns the supported operations and schemas,
so later controller features can evolve without replacing a native conversation's
persisted tool set. Existing observer-only entries retain their original tools;
the adapter never silently changes a native binding to add tools.

`inputs` returns bounded excerpts and original ingress references for up to twelve
human text inputs actually linked to the current owned integrating native entry.
`candidates` reuses the observer. `dispatch` selects an original input reference
and one to five distinct enrolled destinations. It accepts no replacement human
text. Each destination declares a new request, amendment or context relation;
amendments/context require real request IDs owned by the same human/destination.
The conversational model can keep a topic local or ask for clarification through
its ordinary dialogue. New-session creation and broader routing remain pending.

The controller resolves the exact original human message from the immutable
existing ingress journal. Eligibility checks its actual entry/native binding,
owner, live allowlist, journal state and original admission generation. The
complete selected plan, source identity and request links are retained in one
SQLite transaction before transport. A rejected target/relation rolls the plan
back without starting any worker. Source text/origin cannot be replaced, and a
closed native tool cannot commit a previously unadmitted plan. No additional
message bus or autobiographical memory store is introduced.

After plan commitment, each original input follows the existing per-target
queue/steer/return path under its captured ingress generation. The deliveries are
independent of the front dialogue's lifetime; closing speech or an integrating
turn does not silently retract work already admitted. Repeating the same source
and selected plan returns retained identities/outcomes without another dispatch.
An uncertain or known-unsent outcome uses the existing explicit recovery path.
Admission/native acceptance remains separate from worker-declared incorporation
and task completion.

Worker packets identify the integrator, original human and original ingress
reference, retain the original message unchanged and label controller context
separately. Their bounded recent target context includes original source order
and transport state. A later original correction takes precedence within the same
channel even if an older semantic selection completes afterward; transport
admission order cannot rewrite human chronology. Context excerpts are bounded,
and incomparable channels do not establish an automatic precedence rule.

## Verification and remaining scope

The native identity and deferred-approval foundations are merged in #121/#123.
The controller connects the registry, explicit ingress, live steering, question
presentation and correction-aware return. `tests/routing_io.py` exercises the
process boundary with synthetic Telegram HTTP, native WebSocket and persistent
SQLite peers. Registry/publication tests distinguish preparation, uncertain
transmission, native acceptance, worker declarations and task completion.
These are automated fixture checks; they are not a receiving deployment or a
real model's semantic coverage qualification.

`tests/routing_native.py` is a separate opt-in qualification against the selected
existing native daemon, using synthetic Telegram HTTP receipts. It creates only
isolated test conversations and retains its SQLite journal, original inputs,
configuration and reports. Pass `--run-native`, an existing `--native-home`, the
native `--codex` executable and a new private `--state` directory. It exercises
live correction, independent work, reverse completion, entry responsiveness and
original-human/controller provenance, checking produced fixture contents
separately from acceptance and worker coverage. Scoped cleanup must be confirmed;
it never initiates a global Stop. `--resume` is restricted to the first input of
an incomplete fixture whose native threads were confirmed idle and whose input
remains known unsent; it uses the existing recovery command and retained identity.
This test does not establish real Telegram delivery, production deployment or
currency cost. Debug-level native preparation stage/elapsed logs contain no
message payloads and distinguish proxy initialization from thread binding.

The authorized native-model journey passed on the CI-qualified `a25f877` binary:
Alpha incorporated a mid-work rate correction in its actual fixture output,
Beta completed independently first, and the integrating entry answered while
Alpha remained active. Original-human/controller provenance, worker coverage,
exact synthetic return bindings and terminal native status were checked
separately. One cold preparation took about 36 seconds; an active correction
was acknowledged in about 66 ms and Beta admission in about 759 ms. These are
individual observations under the test host's load, not latency guarantees.
Native token totals were recorded; currency cost remains unknown. That journey
used synthetic Telegram receipts; it does not establish live Telegram delivery.
Receiving adoption was subsequently observed, including blocked/active goal
preservation and exact collector reattachment, in
[#113's deployment record](https://github.com/AlterMundi/telecodex/issues/113#issuecomment-6239250452).
The later voice/device journey above separately qualifies actual native output
through the adopted device path; deployment health alone is not that evidence.

Routed human-action declarations use the existing validated registration path
and remain owned by the actual native worker. The controller points to that
worker's `/pending` surface. Entry-wide canonical request presentation now exposes
questions and approvals through the existing owner-local source and authenticated
client, including full proposal paging and explicit response receipts; see
`tests/conversation_requests_http_io.py`. Invalid declarations remain retained
for inspection.

Routed file output remains retained with its worker turn. This text adapter does
not upload it through the legacy worker-topic uploader: attachment publication
needs the same per-request correction and return reservation as text.

The original roadmap's later increments are tracked in the owning issues rather
than inferred from this early two-session pilot. The current receiving source
includes semantic selection/new-session creation, observer/interviews, canonical
requests/results, text/voice/device input and the evolving routing graph.
Attachment publication retains the limitation above. Cross-body activation is
deferred by human direction. The configuration above is opt-in and does not
enroll arbitrary new sessions.

`tests/attention_io.py` exercises twenty retained contexts with at most two active
synthetic workers. During sustained Alpha progress it steers Alpha, keeps the
integrating dialogue available, reads an actionable native question without
answering it, and reads Beta's completed canonical result directly. It then
drains the remaining work and waits for committed return receipts. Reported
delays are observations of the local fixture, with zero model calls; they do not
measure provider latency, billing or human intent. Real human routing corrections
and clarification burden remain unqualified by the synthetic routing corpus.

`tests/semantic_routing_io.py` qualifies original-input discovery and dispatch
through the process boundary: rejected model-authored replacements, one atomic
two-target selection, repeated-selection deduplication, a correction while the
integrator remains active, and an older semantic selection arriving after an
already accepted correction. The delayed case inspects actual packet ingress
references and retained correction context; synthetic worker output does not
prove that a real model obeys the precedence instruction.

`tests/observer_tools_native.py` is an opt-in continuation of the retained native
fixture. It qualifies actual observer tool calls in one new integrating entry
and native tool restoration across listener restart, preserving earlier source
bindings and completed reports. It does not qualify semantic dispatch or real
Telegram. Its narrowly guarded `--resume` continues only the pending second
entry turn after the recorded reader-method failure; completed turns are never
replayed.

## Observer synthesis settings and capacity

`interaction.observer_model` and `interaction.observer_reasoning_effort` select
synthesis independently of source work sessions. Omitted model preserves the
source model; omitted effort preserves the native default. Select a model/effort
supported by the receiving account. Existing unchanged cards remain reusable;
changing synthesis settings does not force a new model call. These settings apply only to ephemeral
observer summaries; they do not modify source bindings, goals or preferences,
and do not change other handoff/merge summarizers.

All observer consumers share two synthesis slots across the receiver, including
concurrent text commands and native tool calls. Original-source reconciliation,
unchanged-card reuse and inspection of retained attempts do not wait for these
slots. The retained `summarizing` phase includes queued attempts; it is not proof
that inference has started. Ownership/native binding is rechecked after waiting.
Shutdown releases waiters into retained uncertainty, without retrying model work.
Foreground dialogue and worker capacity remain independent. This is an observer
capacity bound, not a provider-wide token, spend or inference limit.

## Discovering existing owned conversations

Set `interaction.discover_owned_sessions = true` to include existing, currently
bound conversations owned by the configured human in the same chat. The default
is false, preserving explicitly selected profiles. Discovery excludes the entry,
other humans/chats, unbound sources and bindings marked for replacement. It reads
only receiver metadata: it does not enumerate unrelated native histories, synthesize
summaries or start work. The resulting registry is shared by observer inventory,
explicit selectors and dispatch; ownership is checked again by those operations.

An explicit owner rename updates the routing selector of an existing
destination, including a target declared in configuration. This carries over
the same stable topic ID, worker and native binding. Single-token titles can
select a topic by name. Use `#tID` for duplicate names, multiword titles and
titles reserved by another route. Discovery does not change client grant
scope or expiry. Changing the receiving configuration changes its binding bytes;
existing companion credentials require the supported explicit owner
reauthorization before they can use that binding. The number of local targets has
no limit. Native tool restoration for
existing work threads follows the same existing enrolled-session lifecycle.

## Creating a distinct work session

Set `interaction.topic_workspace_root` to an existing owner-selected
directory for conversation folders. Managed Telegram `/topic`, `/fork`,
`/merge --new` and controller creation require that root before creating the destination. Allocate one
owned child from the confirmed title and stable chat and topic IDs. Its
initial execution directory is inside that child. Codex, Claude and Muse
take that directory on every turn. The ACP workers (agy, Goose, Qwen and
MiniMax) take it when their owner profile names the same root as
`topicWorkspaceRoot`. Without it a worker runs only in its fixed `cwd`, and
creation is refused with `fixed_topic_workspace_unavailable`. A selected Claude console must match the topic directory supplied
by Gateway before accepting input. The shared creation journal freezes the
root before either external operation and reuses its confirmed topic ID on
recovery. A direct Telegram command is retained by its original update ID. It
binds the new topic without sending a model prompt. Use the owner creation
status and resume controls for a confirmed topic or known-unsent command.
Use `creation status-update UPDATE_ID` to find the direct command's operation ID.
An unconfirmed Telegram call requires the existing receipt reconciliation.
Once Telegram confirms a new topic, ordinary messages received during workspace
setup remain in the canonical ingress journal before native submission. The
same topic dispatcher releases them in Telegram update order after the setup
commit, including after a Gateway restart. A changed owner or Stop epoch
retires the retained original. An interrupted native dispatch keeps its
existing uncertainty instead of entering this recovery path.
For a controller-created topic, the first scheduling attempt for the original
creation instruction precedes the release. Its exact transport phase remains
inspectable. After restart, the interaction journal keeps known-unsent and
uncertain instructions distinct. Releasing later Telegram input never
retries that initial instruction. To check ready-topic input after a separate
maintenance hold is removed, use the owner `creation resume ID` control.
The topic row stores the result
for both Codex and Claude. Gateway records the permanent folder separately
from the execution directory. `/pwd` displays both. Renames and explicit checkout selection keep
the permanent folder. A pre-existing directory without a retained allocation
is treated as a name collision. The gateway stages the ownership marker before
publishing the complete directory on Linux or macOS. A retry reuses the staged
folder or checks the published marker against its recorded allocation.
Keep a journal-aware Gateway selected while direct creations have pending
receipts. A previous binary can read the additive database schema but cannot
recover those receipts.

Existing topics, deliberate native forks and explicitly imported projects keep
their workspaces. Select the existing project checkout from the topic controller
when a project already has a working tree. The earlier
`interaction.independent_topic_workspace` remains a shared fallback for profiles
with no per-topic root and for retained intents that already selected it.

From the topic's active controller, call `topic_workspace` with
`{"action":"status"}` to inspect its permanent folder and execution directory,
or `{"action":"adopt"}` to allocate its permanent folder. This uses the owned
topic and the configured workspace root on any conversation surface, including
DaimonApp. Adoption reuses the recorded folder on retry and preserves the
current execution directory and native history. Stop, maintenance and unfinished
creation holds apply. The local operator can use `topics workspace status TOPIC`
and `topics workspace adopt TOPIC SESSION_ID` through the same writer.
Use `topic_workspace` with `{"action":"set_cwd","path":"/absolute/project"}`
to select an existing checkout for subsequent turns without moving any files,
rotating native history or changing the directory of an active turn. The
equivalent local control is `topics workspace set-cwd TOPIC SESSION_ID PATH`.
A worker profile that requires a fixed directory rejects a different checkout.
The controller advertises the actions available for the current turn and
profile. A Claude attributed return can read its own workspace status.
An explicitly selected empty Claude topic starts in its new permanent folder
when a root is configured. Existing topics keep their current binding until
relocation is qualified. Use
`topics workspace plan TOPIC SESSION_ID [CANONICAL_REPO]` to read the binding
and selected Git commit before preparing a migration. The local operator then
uses `topics workspace prepare TOPIC SESSION_ID MIGRATION_ID [CANONICAL_REPO]`,
`commit TOPIC SESSION_ID MIGRATION_ID` and, before new input, `abort` with
the same arguments. See
[Preparing topic workspace migration](topic-workspace-migration.md).

During an active paired-human turn in a Claude work topic, discover
`topic_history` through the local Gateway controller. It searches earlier
paired originals and their confirmed final replies in the same topic and
logical generation, including records tied to a different native Claude
session. It searches the most recent 192 completed turns and returns up to three
complete, bounded exchanges. When a Claude turn also accepted follow-up input,
the lookup returns it as one exchange only if the original and every follow-up
can be matched to the exact same-topic paired text or caption. Follow-ups are
labelled in Gateway journal order. Turns with uncertain steering coverage, other
authors, or a voice transcript without a verified text or caption are excluded
from this multi-input lookup. It ranks exact phrases first and can also find
unversioned work by matching several complete words in one exchange. Use it
when a question refers to prior work missing from the resumed context. A no-match
result describes the retained, searchable records. The tool starts no
native session, joins no other topic and changes no selected binding.

Ordinary paired input that names a versioned project or a numbered topic
reference can also bring matching exchanges forward before the Claude turn.
The existing topic and generation bounds apply. An exact reference can recover
older text even when the same native session resumes with compacted context.

When a paired human replies to a completed Codex worker answer, a Claude turn
for that same topic can receive the exact answer after a harness change.
Gateway verifies the captured text digest, topic and generation before
submission. The attached text is historical context. The reply keeps its
existing destination and current human request.

The stable integrating controller exposes `create` for a clearly distinct task,
after inspecting existing candidates. Its arguments select a retained original
input, a single-token topic name, a reason and up to five enrolled observer
context sources. Ambiguity and a busy worker call for clarification; neither
justifies a new session. Context interpretations retain their source, revision,
support indices, freshness and boundedness, separately from the exact original
human input. Selected context does not authorize repeating source effects.

An interaction profile may start with no enrolled targets; an empty inventory
is not by itself a reason to create a session. One immutable creation intent
reserves the original input before any topic RPC.
When controller capability `create.after_dispatch="retained-source/v1"` is
selected, an explicitly requested remaining distinct clause can create its one
additional topic after another clause was dispatched. Preparation freezes the
existing canonical source ID/hash. Enrollment reuses that exact source and adds
only the confirmed creation topic; original targets, instructions, request IDs
and source bytes stay unchanged. The receiving context identifies this additional
scope and preserves existing work. Exact old dispatch retries remain readable;
arbitrary target widening, changed source/intent, duplicate title and uncertain
creation replay remain refused. Inspect the original's `creation_status` after
failure; `not_found` permits correcting a known pre-admission refusal through the
same controller, never a raw topic/store write or a replacement human original.
A receiving worker without `create` authority returns the exact supported recovery
to the existing integrator; it does not borrow the integrator's private grant.
With `telegram.enabled=false`, creation reserves a receiver-local destination in
the same SQLite transaction as its receipt. It reserves configured target IDs,
stored sessions and retained creation destinations, including targets that have
not initialized a session yet. No Telegram request or token is required. The
existing initialization, enrollment and exact-original dispatch follow unchanged;
these local destination IDs do not claim Telegram topic creation. Recover an
interrupted known-unsent creation with `creation_resume` and its retained original,
not a replacement input or a new creation ID.

The enabled Telegram topic adapter waits for outbound capacity, revalidates
original ownership, native binding and ingress generation, and marks the one
mutation immediately before HTTP. A failed pre-send check is known unsent. A
lost or invalid topic receipt is uncertain and is never retried automatically.
Creation `name` is the human-visible Telegram/native title, including ordinary
spaces (1-64 UTF-8 bytes, no surrounding whitespace, control/markup characters
or reserved `tID` titles). A multiword title enrolls under the returned stable
`tID` selector; it is never silently renamed into a single-token title. Existing
single-token labels retain their selector. The store reserves the title across
creation intents, including uncertain effects, to prevent duplicate creation.
Fixed pre-admission title/argument failures return `creation_rejected` with a
specific code and `stage=before_intent`; private error chains remain hidden.
Inspect `creation_status` before correcting the same original's arguments:
absence describes one read, not permission to replay a concurrent operation.
Changing from dynamic tools to scoped CLI does not bypass the same controller.

`creation_status` takes the original `input_update` reference to inspect the
retained operation even when the original tool response was lost. A confirmed
topic is retained if later initialization or admission fails; inspection is not
a request to create another topic. The explicit `creation_resume` operation takes the original `input_update`.
It transactionally claims only `retained_unsent` (one still-unsent topic mutation)
or `retained_topic` (initialization/admission of the already confirmed topic).
Concurrent, completed and uncertain operations are inspected without replay.
Original owner, binding and ingress generation must still be eligible; a new
request cannot revive a retired original. After commitment the resumed operation
continues independently of the front dialogue, using the same checked HTTP seam.
Failures retain the last known boundary. `creation_status` also exposes actual
instruction IDs/phases for the existing downstream known-unsent recovery path.

The existing empty-session initializer copies the selected entry settings into
a fresh owned destination. Final admission atomically enrolls that destination
and retains the original instruction, then uses the same independent worker
delivery and return path. Enrolled created destinations appear in observer
inventory, explicit selectors and status without modifying the static config,
and remain available across restarts. Creation cannot change an existing input's
selected target plan or grant access to another human's sessions. A new topic or native acceptance is not proof of
incorporation or task completion.

## Worker capacity and retained contexts

`interaction.max_active_workers` defaults to two, matching the actual qualified
two-worker native pilot; it may be selected from one to 64. It bounds actual integrator worker launches in this listener. Direct human/native-control launches do not consume that quota; registry eligibility alone is insufficient. It does not claim a provider-wide model-call,
child-agent or monetary limit. The integrating entry and bounded observer
synthesis remain separate. No twenty-worker latency or cost guarantee follows
from retaining twenty contexts.

Waiting workers retain their input and one ordered writer reservation. They
acquire capacity before native preparation, context work or user presentation.
Corrections to a worker already running use its existing native steer path.
Corrections to a waiting worker stay queued and join that actual execution when
it starts. A scoped interruption can withdraw a waiting execution without a
native RPC; its admitted inputs remain known unsent for explicit recovery.
Owner, captured input generation and maintenance/Stop fences are checked again
after the capacity wait. A queued goal revoked during that wait cannot activate;
attached inputs remain known unsent. Existing explicit Stop-resume validation
stays intact.

`/interaction attention` reports current-instance active/waiting reservations,
peak concurrency and capacity waiting time without a model call. These counters
are not task completion or receipt evidence and reset with the listener; durable
request/result/return state remains in the existing journals. The semaphore is
FIFO for waiting acquisitions. A native turn keeps its permit until its local
execution finishes, including native goal/tool waits; this is not preemptive
round-robin scheduling. Higher-load provider costs and attention policy still
require their selected live qualification.

## Attributed requests between local work sessions

A selected enrolled worker can use the stable `interaction_controller` envelope
with its own role-specific capabilities. `inputs` identifies accepted inputs in
that actual native execution. `session_request` selects an original human parent,
a stable caller request ID, one existing unambiguous topic and at most 16,000
bytes of session-authored text. It does not copy a transcript or create a topic.
Worker `capabilities` pairs each target's display title with its stable
selector, and lists them compactly first as `destinations`. The read-only
`targets` operation returns every owned topic any topic session can address
(Codex, Claude SDK or console, Antigravity, Muse and other portable workers),
marks the caller with `self` and names `general`. Any owned topic can ask
another directly; it does not need the integrating conversation to relay.
Use the selector in the tool call, including for titles with spaces.
For ordinary coordination, including sending an existing report to another
topic for its work, omit `report_to_topic`. This works across harnesses.
A request is visible by default when it comes from a paired human original,
both topics belong to that human and the destination supports visible
handoffs (Codex-served topics and portable adapters with selected reports;
the target's `visible_handoff`). See [visible handoff notices](#visible-handoff-notices).
Set `report_to_topic: false` to keep such a request private. Other
destinations stay private when the flag is omitted.
If Gateway returns `topic_report_destination_unsupported` with
`admitted: false` for an intended internal handoff, correct the call in the
same turn with the original request ID and omit that flag.
Use `session_requests` with `request_id` to inspect a single retained
dependency, its transport phase and linked native turn status. An empty call
returns only the recent count and a latest ID. Use `list: true` for the
latest sixteen dependencies. `session_receive` returns the selected record
and canonical evidence, with the recent list available via
`include_requests: true`. `session_request` acknowledges the admission
without echoing the submitted text. If it is waiting behind an active turn,
`waiting_for` describes the observed reason. A visible caller notice can
include that reason before the notice is sent.

A request from one owned topic to another enters the target's running turn as
an attributed steer instead of waiting for that turn to end. This applies to
Codex turns and to Claude workers that negotiated native steering, for both
local requests and their canonical results. Its packet keeps the requesting
session, parent instruction and local request ID. Each request keeps its own
result: a declared answer covers only the request IDs it names, and a Claude
live answer is tied to the one accepted request ID and native reply receipt.
A Claude request incorporated into the turn's final answer is answered by that
final result. Attachments, holds, and Qwen and MiniMax turns keep their existing admission
paths.

Attributed steers have lower priority than the paired human. Within one
running turn, a session-authored input is submitted only after every earlier
steer of that turn has a native outcome; a Claude steer settles when the
native turn reports incorporating it. Until then the request stays queued and
`waiting_for` reports that it waits for earlier input. Human inputs are never
held, so a human input that arrives meanwhile reaches the turn before the held
request. If the turn ends first, held requests start the next turn in the same
priority order.

A handoff
retained before its first local turn after a writer rollover is no longer in
the active queue. Under the existing owner authority, recover its frozen request
with `daimon-gateway --control CONFIG input handoff-recover LOCAL_REQUEST_ID`.
This resumes the same attributed handoff only while its original admission
generation and target remain valid. An uncertain handoff is inspection-only.
A helper can coordinate with one further topic through `session_request` using
the active attributed instruction as its parent. Our general conversation uses
`coordination_inputs` to discover that parent. This preserves session authorship,
uses the same bounded dependency budget as the original human instruction, and
returns the result through each originating session. Looping back to the root,
further chains and public topic reports are excluded from this continuation.

### Hold a local request

Add a `hold` to `session_request` when the human wants work to begin after a
condition. `expires_at` is required and at most seven days from admission.
The request ID, original human direction and selected topic remain pinned.
Gateway evaluates these conditions without starting a model. Example `hold`
objects, with the time and request ID supplied by the caller:

```json
{"start":{"not_before":"2026-12-01T13:30:00Z"},"expires_at":"2026-12-01T14:30:00Z"}
{"start":{"after_request":{"request_id":"7b572dc3-2e95-4454-8051-46202542d711","outcome":"completed"}},"expires_at":"2026-12-01T14:30:00Z"}
{"start":{"capacity":"target"},"expires_at":"2026-12-01T14:30:00Z"}
{"start":{"all":[{"idle":"target"},{"capacity":"target"}]},"expires_at":"2026-12-01T14:30:00Z"}
```

`idle: target` holds a low-priority request (for example the nightly learning
harvest) while the target topic is busy or has a running turn, so it starts as
the next turn and never steers into running work. Gateway re-evaluates it with
the other hold conditions; it does not wake a model.

Use `{"start":{"all":[...]}, "expires_at":"..."}` to require every condition.
`after_request` selects a retained request of the same caller. Its default is
`completed`; choose `any` for a confirmed terminal outcome. Missing or stale
capacity keeps the request held until expiry. Capacity can be observed on the
shared Codex server, the selected Claude subscription, and Muse subscriptions
that report fresh usage. A request without a capacity condition still works on
a provider that omits usage. A verified Claude rejection before work can be
held until the retained profile reports capacity after its recorded reset.
Ambiguous submissions and interrupted or partially executed work require
inspection. They are ineligible for automatic retry.

Consult-only arbiter topics (for example SabioGPT and SabioClaude) add
Gateway-enforced single-answer, visibility, no-goal/loop and turn time cap
rules to this path, plus optional reason/evidence, quota and token limits; see
[arbiter-topics.md](arbiter-topics.md).

Use `session_holds` for active holds linked to the current topic and
`session_requests` or `coordination_graph` for the retained outcome. An owner
can run `daimon-gateway --control CONFIG hold list`, `hold show ID`,
`hold cancel ID` or `hold release ID`. Cancellation and expiration return
structured Gateway results to the original caller. When the current paired
human's original directly contradicts a hold, use `session_request_cancel`
with the exact request ID and original instruction from `coordination_inputs`,
then tell the human what was canceled.

Runtime context names the selected worker topic and instructs it to distinguish
its task from integrator-only clauses in the unchanged human message. This is
model guidance, not a retained per-destination task partition. Dispatch stores
the entire original for every destination; commentary about a split does not
encode one. Follow [routing ownership](interaction-routing-ownership.md) for
mixed requests and corrections. A local helper request does not transfer the
original request, its owner or its human-facing return responsibility. For a continuing request,
coverage declarations explicitly include earlier applicable instruction IDs whose
constraints were actually carried forward, together with new incorporated context.
A declaration covering only the most recent message does not establish cumulative
coverage. Missing or unresolved constraints remain visible rather than being
inferred from a prior answer or native history. For publication, a completed
correction with an exact earlier delivery receipt for the same request and
current topic generation no longer counts as pending on a later result. This
does not add coverage to the later declaration. The sender rechecks the pending
decision before submitting the part and can prepare the first part again after
a typed rejection before submission.

Local requests, helper answers and return-only caller wakeups retain their original
provenance but do not inherit permission to publish into that human conversation.
The backend freezes an internal audience per canonical delivery. Such records
remain available for dependency return/inspection, but are excluded from ordinary
presentation reads, direct source reads and final transport reservation. Returning
context does not publish a helper answer or request an unsolicited caller narration.
The exception is a promised result: when the caller yielded with a saved
continuation for a direct human original, the final return comes back to that
original, the original counts as covered, and the caller's covered answer is a
public reply to it. Any direct human message the answering execution covers
also gets its public reply even when the declaration omits its request. A
console or collector notice never publishes the raw coverage declaration.
In a Codex turn rooted in an authenticated local session request or return, the
paired owner can steer the active topic until it has emitted a final answer.
Gateway freezes the existing internal
audience before offering the human original. Native acceptance retains the
human receipt. Existing drafts, result text and the helper return keep their
original audience. During a known refusal before submission, normal queue
selection can still give the original its own turn. An uncertain submission
never authorizes a repeated send.

A current covered human input in the caller's actual execution can still produce
one ordinary human-facing answer incorporating that evidence. A genuinely deferred
logical human task can also complete once across physical turns when its cumulative
human/context coverage is current and complete; a previously completed human request
is not re-announced merely because internal context arrived. Unreported or partial
helper coverage stays internal and cannot reserve a completed return. Internal-only
executions also do not inherit an older native progress return binding. Legacy
records use retained session authorship/coverage without erasing any delivery or
uncertain-send receipt. Later corrections keep their existing freshness semantics.
When an independently admitted paired human input arrives during a private
native turn, Gateway retains it on the existing topic queue for its own native
turn. It uses the same logical topic and native session. The private result may
still return to its caller. A later human input cannot widen the already
selected audience, and recovery never resubmits an earlier accepted original.
If a Codex collector failed locally after the direct Telegram input and its
final native item were retained, the matching native receipts can still
qualify an already admitted dependency result for return. Gateway checks the
same physical turn, topic generation, owner and current binding. A receipt
from another execution cannot satisfy that check. The scope is the retained
result, and the failed collector cannot authorize a new handoff.

An attributed local request to Claude can use the destination's paired host
tools when its exact retained parent came from the authenticated paired human.
The companion lane and unattested parents keep the scoped tool set. The
recipient receives the request as session-authored context and cannot use it to
authorize a second dependency. Gateway checks the retained parent independently
of the helper's text.

When a paired human explicitly requests a visible handoff, `session_request`
can set `report_to_topic` for a destination with a compatible connector. The
caller must be bound to an authenticated Conversation original or an exact
Telegram receipt. The completed answer uses the same working native history
as paired direct turns in that topic. The
topic's Conversation and Telegram views receive the selected request, labeled
with its sending conversation, and its canonical result. Both are projected
when the report completes. Private sibling handoffs remain internal. The report
freezes its destination and keeps its separate internal return.
Gateway projects the canonical delivery identity and verifies both conversation
generations. The projection uses negotiated adapter capabilities and retained
evidence, independent of the harness name. Each adapter translates its native
signals into the same receipts and enforces its own packet limits. An adapter
without early incorporation evidence can publish after a canonical result
settles if it supports selected reports. The current portable adapter
qualification for selected reports is Claude.
A routed handoff starts work in the receiving topic's first turn. Gateway no
longer runs a preliminary acknowledgement turn before the work. The packet
keeps the handoff's attribution: the requesting conversation, the authorized
human and the request record. The handoff request, running and result
receipts are unchanged. `handoff_acknowledgement_topics` is retired; Gateway
still accepts it in an existing profile and ignores it.

An acknowledgement that an earlier release already published keeps its record
and history. Its retained original still runs once, with the handoff work
framing, in the same native session. Gateway does not create new
acknowledgements and does not replay an uncertain one.

`tests/handoff_direct_work_io.py` exercises both surfaces with simulated
native peers. Run `python3 -B tests/gateway_native_handoff_io.py GATEWAY_BINARY
CODEX_BINARY` for the native App Server journey with a loopback provider and
Telegram disabled. Use `--sandbox danger-full-access` for that owner policy.

Connectors that can prove early native incorporation may negotiate an
`input_accepted` receipt. Gateway retains the exact evidence on the admitted
instruction and queues the attributed handoff for the selected destination
topic in the same transaction. Conversation can show that handoff during the
native turn. Telegram uses the existing publication queue and revalidates the
selection before sending. The final result settles separately and keeps the
handoff in the normal Conversation history without a second Telegram send.
An incorporated
input with an unobserved result must remain uncertain even if the worker
subsequently reports a pre-submission refusal.
The opt-in `FOREGROUND_TEST_VISIBLE_HANDOFF=1` case in
`tests/foreground_signed_io.py` holds the Claude response stream open after
incorporation. With `FOREGROUND_TEST_TELEGRAM_TOPIC=1`, the case uses the
selected SDK and CLI with a loopback provider and checks the attributed request
in Telegram and the authenticated Conversation workspace before releasing the
final response. It also checks the return to the caller and stable request reuse.
Use `FOREGROUND_TEST_VISIBLE_HANDOFF=entry` to exercise a directly accepted
paired input in the general conversation. The direct receipt retains the
original before any destination plan is chosen. The first explicit dispatch
freezes its own destinations, and an attributed request can still use the
active direct receipt.
Telegram revalidates corrections and authorization before each attempted part.
An uncertain send is left in its original queue record.

### Visible handoff notices

Every visible handoff is announced through the existing `topic_publications`
queue. The default applies when `report_to_topic` is omitted, the caller's
parent is a paired human original (an authenticated Conversation original
or an exact Telegram receipt, never a Tribu or session-authored source), the
request is not an onward helper chain, caller and destination are owned by
the paired human in the same chat, and the destination supports visible
handoffs: Codex-served topics, or a portable adapter with selected reports
(Claude, Antigravity, Qwen, MiniMax; not Muse). Otherwise the request stays
private. An explicit `true` keeps its existing refusal when these conditions
fail; an explicit `false` is a private opt-out. Reusing a request ID without
the flag keeps its retained choice.

When the general conversation is served by Claude, its accepted direct
parent keeps the conversation's logical anchor. Onward handoffs validate that
anchor and the original turn's current generation instead of treating the
anchor as a physical Claude session. They still require a current eligible
first handoff and do not inherit permission for another onward hop.

| When | Caller topic | Codex destination topic | Portable destination topic |
| --- | --- | --- | --- |
| Admission (same transaction) | `→ Request to #dest · queued` (or held) and the request text | `← Request from #caller · queued` and the text | Existing `portable_handoff_input` / `portable_report_request` |
| Native acceptance | `▶ #dest started the request · running` (portable: only with early incorporation evidence) | `▶ Working on the request from #caller · running` | Existing early handoff projection |
| Completed canonical return | `← Result from #dest` and the canonical result | `→ Result for #caller` and the canonical result | Existing `portable_report` |
| Rejected, uncertain, canceled, failed after acceptance, hold canceled or expired | `✕ Request to #dest · <state>` | `✕ Request from #caller · <state>` | `✕ Request from #caller · <state>` |

Notices use kinds `handoff_request`, `handoff_running`, `handoff_result`
and `handoff_outcome`. Portable destinations never receive the first three,
so their existing report is not duplicated. Outcome notices carry only the
state, never helper text or drafts. Before each claim and each attempted
part, the store rechecks the retained request, `report_to_topic`, both topic
owners, the admission generation, withdrawal and, for results, the completed
return. An outcome is also rechecked as still terminal: a requeued, re-held or
later accepted input retires it, and a published result supersedes it. A
failed check retires the notice. The destination's native progress, drafts and
internal return keep their private audience. The notices are not subject to
the `telegram_projection` presentation selection, but still require Telegram
to be enabled. Bodies are plain text rendered through the existing escaped
Markdown projection. Progress-only returns publish no result notice.


A local dependency is a single level: another session's request or result cannot
serve as a human parent. An accepted original human instruction can authorize at
most four dependencies. Self-addressing is rejected. Reusing a request ID retains
the same bytes, target and outcome; changing the ID to hide uncertain submission
is not recovery. Native acceptance and worker-declared coverage remain distinct
from observed incorporation. Existing explicit controls and known-unsent recovery
use the same instruction journals as human routing.

Admission is nonblocking. A caller can continue independent work or finish its
turn with a dependency deferred; it must not poll or wait in a tool loop. To
yield, the caller saves its `continuation` (at most 4000 bytes, the same
request ID) and ends its turn, so the integrating conversation stays free for
the human while helpers, CI or long work run. The continuation is stored with
the open request and comes back once inside the completed result, attached to
the same original; it is the caller's own note, never a human instruction. At
every writer boundary a direct human original that waits only behind internal
returns is served first, keeping the order among human originals and among
returns. While the writer stays busy, the silence supervisor names what it is
running: "recibido; la sesión está con X y después sigue con el tuyo", with a steer
waiting for its native receipt where the harness accepts one. The
helper's current canonical report can reserve an attributed context input to
the original logical caller. A report that explicitly covers and defers the
dependency returns the advance once and leaves the request open. A completed
report closes the request and returns the final result. An active caller can
receive it through steer where supported. Otherwise it enters the same logical
topic through the existing worker queue and capacity limit. When the exact
accepted helper turn has a retained final answer without completed coverage,
Gateway can return that final answer once as `final_unconfirmed` evidence. It
leaves the dependency open and preserves correction and binding checks. The helper result is attributed evidence, not a
new human instruction. Original request and return references survive logical
session renewal, while the original native executions stay in provenance.

A topic's `/interrupt` ends its selected native turn and retains existing
dependencies. A topic's `/stop` or goal pause/clear withdraws future continuations
and the existing accepted parent grants. It preserves already accepted helper
work and its canonical answer. Retired input generations cannot authorize a
new request or return. Queued withdrawn context remains known unsent; in-flight
uncertainty is not relabeled as cancellation. Existing completed returns remain
historical evidence.

If a process stops after saving a helper answer but before reserving its return,
`session_receive` can explicitly select that retained local request ID. It uses
the existing canonical result and reserves the missing context once, without
running the helper again. Already reserved or uncertain returns are inspected;
they are not automatically replayed. Other known-unsent input recovery remains
explicit. A paired Claude caller can use the same operation from its active
native turn. The return follows the current scoped route into the same logical
topic. For a paired Claude caller, the tool also returns `canonical_result`
when a current answer or progress observation remains readable under the same owned topic
generation and the original native request had been admitted. The read can
succeed after a quota cut prevented the old caller from receiving a return.
`dependency_status` distinguishes `completed`, `progress` and
`final_unconfirmed`. A later collector failure can still expose already reserved
evidence from the same binding. The read itself neither asserts delivery nor
marks deferred work complete.
A Claude turn opened by an attributed return can use this read with the same
owned-topic and generation checks. It cannot reserve or dispatch another return.
This adapter installs no polling or background model attention.

`/self#Name` is a local conversation selector equivalent to `#Name` at the start
of a human message; it is not a Matrix scope or an alias for `/we` or `/tribe`.
Quoted or incidental selectors do not dispatch. Duplicate names require selection
of the stable `t<topic_id>`; a native renewal does not silently choose a different
logical conversation. A worker may use the same local spelling in its structured
selected destination. This grants no cross-body routing.

Native tools persist at thread creation. Newly created enrolled workers advertise
the controller; existing native threads without that registration are not silently
replaced. Runtime and real receiving qualification remain distinct from synthetic
process tests. No live deployment or general twenty-model throughput follows from
this source implementation.

The integrating controller's `target_inputs` operation reads up to sixteen recent
inputs for one explicitly selected owned target. It returns receiver-retained
request IDs, relations, source references, bounded attributed excerpts and transport
states without a native read, summary synthesis or dispatch. These records are
separate from observer interpretations and do not certify task completion. Use
these IDs to link corrections with `amends` or additional material with `context`.
If the intended earlier request is absent or ambiguous, ask rather than inventing
an ID or turning the correction into a new task. Existing native conversations
can discover this operation through the stable controller's `capabilities` call.


## Team board

Work sessions of one paired human share a durable team board through the same
`interaction_controller` envelope on every harness (Codex dynamic tool, Claude
and ACP MCP). It provides the claim semantics of Claude Code agent teams without a
harness flag: `team_tasks`, `team_task`, `team_task_create`, `team_task_claim`,
`team_task_update`, and for the integrating entry `team_task_release`.

Creation names an accepted input of the calling execution as
`parent_instruction`, so each task traces to a human request; it starts no work.
Ids increase per board and are never reused. A claim is atomic and refuses
`blocked`, `already_claimed`, `already_resolved`, `agent_busy` (opt-in) and
`task_not_found`. Only the owner settles a task, with the exact revision and a
bounded result; the owner or the integrating entry may release it to pending, and
`team_task_release` returns every open task of a stopped or redirected session.
At most 64 tasks are open per board. Board state is session-authored coordination
evidence, never a human instruction, an approval or proof of completed work.

## Switching between web and direct conversations

Conversation gives the active native turn first opportunity to steer. An
original deferred without transmission or definitively refused can be offered
again, oldest first, when a native turn starts or new input arrives. A
definitive refusal permits one further offer in the same turn, with at most
three refused offers per original before it stays in the sequential queue. Inputs requiring
fresh execution stay in the sequential queue. A missing acknowledgment remains
uncertain. The receiver retains the queue reason and the turn of the refusal
with the original, using no message text in logs. Reconsidered originals reuse
their existing ID and admission checks; once they leave the queue, stale worker
entries cannot start a duplicate turn.

### Requested next behavior: visible session parity — 2026-10-19

The human requested that a session's Telegram topic also show the integrator
activity visible in its CLI. This supersedes exclusive return-surface selection
as the desired presentation design. It is a pending implementation requirement,
not a claim that the deployed baseline already mirrors those events.

Project the attributed input/transcript arriving through the integrator, useful
native progress and canonical answers into that same owned session's topic.
Keep the correlated response in the requesting integrator conversation. Label
the origin concisely, without displaying relay JSON or internal coverage tails.
Use the existing audience bindings; this grants no other audience access.

These are projections of the same events, not new human inputs, controller
admissions or native executions. A topic projection must never feed back into
routing, trigger another response or multiply copies per associated request.
Retain per-destination publication identity and uncertainty using existing
delivery mechanisms. Failure to mirror must not cause replay of native work or
prevent the canonical integrator return. Ordinary direct topic input remains
ordinary native ingress, outside the router quota and without controller wrapping.
Textual visibility does not require retaining raw audio or sending a second
spoken copy. Qualify coexistence with direct interaction in the same session.

### Baseline behavior before session parity

Web routing selects a return surface for the work it admits; it does not take
permanent ownership of a native session's presentation. A subsequent ordinary
message in that session's Telegram topic retains raw native ingress and restores
commentary, answers and artifacts to the direct topic. This also applies when the
native turn is still running. Selection uses the existing receiver capture order,
so delayed transcription or dispatch cannot replace a later human selection.
The small presentation-selection record is not a router source/instruction and
does not consume routing capacity. Canonical answers already retained in the web
conversation remain history; switching channels never replays model work.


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

## Spoken conversation scheduling

Talk enables new spoken replies when synthesis is available. The browser captures
one utterance between Talk and Send voice, then uses the existing committed clip,
transcription and native delivery path. This is utterance-based ASR and scheduled
speech output; it does not claim continuous full-duplex transport.

New replies and native questions play sequentially through the existing
source/revision-fenced player. Enabling voice does not recite history. Pending
progress from one speaker is coalesced, and a final answer supersedes that
speaker's unspoken progress; every original update remains in the text history.
Capture and transcription preparation pause automatic output. Voice can be
turned off without affecting retained inputs or ongoing native work.

Playback supplies contextual source metadata. It is not proof of human hearing,
a destination selection, an answer or an approval. The next utterance can answer
or change topic. Voice uploads preserve `context_only` through the existing
`context:SOURCE` header form, and automatic question playback uses that same
interpretive boundary. Explicit reply actions retain their existing semantics.

## Live controller fallback for existing native threads

The native dynamic-tool set is persisted at thread creation. An older integrating
conversation or worker can invoke the same scoped controller through
the command supplied in its live runtime hint when terminal execution and
receiving session control are available. A named Gateway supplies
`daimon-gateway --controller TURN_ACCESS_FILE OPERATION_JSON` using its selected
executable path. This invocation uses the existing scoped controller and its
execution lease.

The owner-only access file is bound to the actual local execution and human;
current native/physical binding and role are checked by the existing handlers.
It is invalid on cancellation, completion, binding change or listener restart.
Its token is read from the private file, never placed in argv or normal output.
A dormant local lease can exist for an enrolled direct execution so that a later
explicit routed steer can use it. Ordinary direct text, runtime instructions,
router admission and quota remain unchanged; the hint is disclosed only with
actual integrating/routed input. No new topic consumer or model wakeup follows.

The fallback shares canonical original reservations, dependency limits and
uncertain-outcome behavior with dynamic tools. Inspect retained outcomes rather
than automatically repeating an unavailable/uncertain operation. An old active
execution without a receiving collector/access lease still requires supported
collector attachment; its missing tool is not repaired by replacing history.

## Generated file return

See [retained generated files](retained-artifacts.md) for the explicitly configured
immutable artifact store, logical audiences, device file entitlement and recovery.
File preparation runs independently of native conversation progress.

### Codex live turn completion

The shared Codex collector waits for its exact physical turn terminal even if
Core reports the thread idle first. The normal successful finish closes the
collection checkpoint when the matching native final is already retained.
Publication retains its own receipts. A missing terminal or final, an
unconfirmed submission, and a yield to an active goal leave the corresponding
observation available for recovery. Existing historical observations keep
their original receipts and may still require exact native reconciliation.

### Long observer source turns

The native source reader keeps a 48,000-byte history window. Individual turns
use at most 32,000 bytes, retaining recent original statements and explicit
omission markers when a long-running turn exceeds that allowance. UTF-8 text,
role, native turn identity/status and provisional-versus-completed attribution
remain intact; older completed context can still occupy the remaining window.
A large current turn must not become an empty source merely because it cannot
fit whole. Source-read failures emit fixed diagnostic categories, without private
conversation text. `tests/observer_io.py` exercises a long active turn and unchanged
reinspection without new source work or repeated synthesis.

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

The standing identity is the route for a being's identity on every Claude worker
(SDK, console and Code Mode) and on Antigravity and Muse. Put what the being
must always know (its name, its paired human and how to address them, who is
who in its tribe) in the being's fields of the identity repository and render
it with `scripts/standing_identity_render.py` as described above. A Claude console profile has no `bodyGuidanceFile`: that key belongs
to the ACP workers (Antigravity, Qwen, MiniMax), whose CLIs have no user memory
file of their own, and `console-worker.py --check-profile` refuses it as an
unknown key.

For body-local guidance on Claude consoles only, Claude Code also loads
`CLAUDE.md` from the console's `configurationDirectory` as user memory in every
topic of that body (observed on Eko, 2026-12-12, with `~/.claude-body/CLAUDE.md`).
Use it only when that directory belongs to this body alone, as with a
seat-proxied or unpooled body. A shared pool slot's directory serves other beings
too. The SDK and Code Mode workers start Claude with no setting sources, so they
do not read it; a standing identity is still needed there. Keep the file
owner-private and short; it is read at console start, so a running console picks
up a change at its next start.

### Native runtime fragment limits

Native App Server truncates each additional-context value at 1,000 approximate
tokens (4,000 UTF-8 bytes). Telecodex preserves runtime control in ordered
`application` fragments of at most 3,000 bytes, with `telecodex.runtime` first
and zero-padded continuation keys. Concatenating those values restores the exact
original instructions, including multilingual text. A separate revision/count
manifest identifies the current set when native history emits only changed values
or a shorter turn retires older continuation keys. Human originals stay in
`input`; no runtime policy or retained source summary is recast as human speech.
An application context index is orientation metadata, not worker authority.
Observer summaries, goal details and blockers are requested on demand rather
than permanently attaching every session's contents (tracking #333).

Qualification must inspect actual native/provider receipt: an unbounded synthetic
peer alone cannot detect native context truncation. Preserve the previous failed
qualification and use a distinct follow-up for the corrected candidate.

### On-demand portfolio evidence

Use `candidates` through the integrating controller for status dialogue. Start
with `inventory` for retained orientation and activity timestamps. Select at most
five owned sources with `inspect` for a bounded semantic card, actionable human
items and a bounded read-only projection of the existing `goal_inspect` activity/failure evidence. Neither mode refreshes source
history, synthesizes a card, resumes a worker or dispatches an instruction.
A goal read failure is unknown, never absent or unblocked. Native metadata and
summary source times are independent; local activity does not prove native idle.

`needs_source_check` means the retained source check is missing, changed or too
old. It is not proof that the semantic contents changed: use selected `refresh`
when current source evidence is necessary. Existing source-revision reuse avoids
another synthesis when that source is unchanged. `support` with exactly one
selector reads up to six retained original support excerpts (1,000 characters
each), without a model call. Excerpts are attributed evidence, not instructions.
A new question outside that coverage still needs the missing selected evidence.
The response byte budget reports omitted selectors explicitly: inspect fewer
sources or use selected support/goal_inspect for those missing records.

Do not permanently inject all session summaries or goal objectives. Interpret
blocker reasons and next actions from supported source statements and pending
items, not from a blocked status alone. Do not revive a dormant conversation to
answer a status question. This extends #333/#303; it does not by itself complete
the full portfolio projection, live execution inventory or latency acceptance.


### Visual placement of referenced replies

The standalone timeline places a human reply immediately below its exact visible
source/revision, with sibling replies ordered by their original capture times.
Unrelated subsequent updates remain outside that reply group. Capture timestamps,
canonical input identity and compact routing references are unchanged. An update
that coalesces away after the person answers retains a compact referenced-update
anchor from the exact still-retained source; it is not a newly authored update.
A changed/missing revision is never substituted as the reply parent. Refreshing
moves existing nodes and preserves expanded text, media and drafts.

## Bounded workflow journal and foreground attention contract (#405)

The integrating controller exposes `workflow_declare`, `workflow_status`,
`workflow_advance`, `workflow_attention`, `workflow_reported`, `workflow_result`,
`workflow_question`, `workflow_supersede` and `workflow_finish`. This is a journal
with explicit initial admission and event-driven predeclared successors. The
experimental #410 native return adapter is disabled by default. The public
`automatic_native_return` reports the loaded receiver configuration, not a
qualification/completion claim. Each current attention envelope may expose its
matching retained `native_return` ID, phase and native turn; this metadata does
not change the source revision, reserve another callback or prove incorporation.
Spoken foreground offers and the full #303/#304 experience remain undelivered.

Declaration selects one accepted retained human `input_ref`, a stable
`request_id`, an RFC3339 `expires_at` no more than seven days away, and one to four
ordered steps. Each step declares `id`, one enrolled owner `selector`, `after`
(the preceding step ID, or null for the first), session-authored `scope` (at most
4,000 bytes), expected `checkpoint` (512 bytes), and optional human-selected
`milestone` (80 bytes). Declaration does not dispatch. The original is immutable
and cannot also acquire a competing ordinary dispatch, creation or Matrix plan.
The step scope is attributed integrator interpretation under that human original;
it never replaces the original's authorship or authorizes additional work.

`workflow_status` returns exact current journal/coverage evidence and a revision.
`workflow_advance` selects that revision and reserves one ready step through the
existing instruction journal and worker dispatch. Once started, a committed
current completed predecessor result triggers the same integrator-owned advance
primitive for its next predeclared step. The callback adds no scope and invokes no
integrator model. It rechecks the exact source, original authority, deadline and
current workflow revision transactionally; duplicate callbacks never resend an
existing admission. A restart/uncertain dispatch still requires its owning
known-unsent recovery instead of callback replay. A predecessor must have a
current completed canonical result covering its cumulative instructions, including
corrections. The successor pins that exact predecessor result revision. Its packet
contains a source descriptor, not a copied result body: use `workflow_result`
with workflow ID, predecessor step ID, source revision and optional character
offset to read 4,000 characters at a time. Only the integrating entry and the
admitted successor owner can read it. Workers cannot declare/progress a workflow
or turn its internal step into another helper's human parent.

New successor packets include `predecessor_reader`, with the exact
`workflow_result` arguments, beside the unchanged canonical predecessor source.
Use its plan-step key rather than confusing `source.id` (the canonical result
UUID) with that key. Older admitted packets that expose only `source.id` may use
that exact canonical ID and source revision in `step`: the existing reader
resolves it only within this workflow's already-authorized dependencies and still
checks current owner/native binding, canonical revision, completion and adjacency.
This compatibility read changes no retained source hash/admission, creates no
workflow, sends nothing, and never replays an uncertain step.

Exact admission retries never dispatch an existing instruction. Queued,
known-unsent, accepted and uncertain native operations retain the owning journal's
phases and recovery path. Changed predecessor coverage/revisions expose
`correction_pending` or `predecessor_changed`; an already admitted successor is
retained for reconciliation, never silently replayed. Every required step must
currently complete before `awaiting_integration`; only explicit `workflow_finish`
with that current revision and a final integration checkpoint retains overall
completion. A worker completing one step cannot complete the whole workflow.
`workflow_supersede` requires a later accepted human original with retained ingress
order. It withdraws future/definitely queued work and preserves accepted and
uncertain effects. Existing scoped caller controls also withdraw future workflow
admission. Entry binding/generation changes and expiry retire future progression.

The existing presentation-list response includes `workflow_attention` with schema
`telecodex.workflow-attention/v1`. Its `envelopes` contain workflow/step IDs, exact
canonical result or question capture version, source session, current workflow
revision, reason, optional reporting milestone, deadline and an exact envelope
revision. Reasons include `reporting_milestone`, `successor_ready`,
`integration_required`, `reconciliation_required`, `admission_attention_required`
and `human_decision_required`.
No source body is injected. Question offers are scoped to the step's exact native
execution, exclude approvals and disappear when that version is no longer pending.
`workflow_question` reads the exact offered capture version on demand; it cannot
answer or approve. Existing human-selected question controls retain their own
separate decision revision and admission requirements.

The model-free projection reuses the existing presentation/event transport; it
starts no polling model, coordinator, helper chain or integrating-native wakeup.
Only a committed canonical result can trigger the bounded predeclared successor;
progress events cannot create model work. At most
16 active workflows per entry, four steps per workflow, one result envelope and
two pending question envelopes per step can be exposed. There is one current
offer acknowledgment per step/source slot, with no accumulating callback log or
result-body copies. `workflow_reported` deduplicates an exact integrated offer
across reconnect; it is neither proof of hearing nor a completion/publication
receipt. Admission and canonical history remain retained by the existing durable
request journal; expired/terminal workflows are tombstones needed for exact
identity, not disposable caches. Active projection and acknowledgment growth are
bounded independently of that required history. There is no existing automatic
workflow-journal pruning route to claim as protection. Retention therefore has
an additional hard stop: at most256 workflow rows for the entire listener store,
and at most256KiB serialized JSON per row (64MiB of workflow payload in total,
separate from existing canonical journals/SQLite overhead). Declaration reserves
32KiB within its document for future step/checkpoint metadata. Capacity refusal
is explicit as `workflow_capacity_reached`; exact retained retries and current
workflow progression remain usable. Terminal/expired rows and originals are not
automatically erased to create space. Further new workflow admission at capacity
requires a separately authorized compatible journal archival/retirement route;
until such a route exists, admission stops at the hard bound.

All workflow results stay internal under the existing canonical audience rules.
An attention envelope is evidence, never a human instruction, automatic publication
grant, approval or permission to start an unplanned action. Native entry return
must use an actual attributed internal-context seam, preserving the runtime's
admission gates. The existing local-session return path ultimately submits an
attributed text input to an enrolled worker; it does not establish that seam for
the separately owned integrating Conversation. UI/audio adoption must route
meaningful offers through its selected finite foreground and the existing
Conversation player while internal tracks remain muted, without manufacturing
human input or narrating every progress event.

### Experimental native entry return (#410)

`interaction.native_workflow_returns` defaults to `false`. When explicitly enabled,
committed canonical results and newly retained pending questions select only the
bounded meaningful attention envelopes already declared by the original human
workflow. `successor_ready` is model-free progression and does not cause another
entry model turn. There is no poller, timer or model rewrite of intermediate progress.
An idle integrating entry uses its existing worker/admission queue; a live entry
uses its current native execution. Both submit `turn/start` with `input:[]` and
`toolOutput:{name,namespace:null,output,retain:true}`. No callback text is submitted
as human speech or given a native user-message correlation ID. Ordinary direct
human ingress keeps its existing path. Native admission, Stop, generation, writer
ownership and maintenance fences remain authoritative.

The retained return is in the same bounded workflow document: at most16 source
revisions per workflow, each with an envelope of at most2,048 bytes, and capacity
reserved for later step/final checkpoints. The existing document cap still applies.
The existing execution journal supplies the local/native turn binding; a bounded
index (at most32 returns per local execution) links it to the workflow receipt.
These are transport receipts, not another queue or coordinator. Capacity leaves
pending source evidence visible; it does not silently drop the workflow or grant
new model work. Source text remains available through exact `workflow_result` and
`workflow_question` reads.

Before native submission the adapter retains intent and rechecks original authority,
expiry, generation and the exact source revision. It records `submitting` at the
native boundary, then distinguishes `accepted`, `rejected`, `uncertain` and
`retained_unsent`. Restart changes an unsubmitted reservation to `retained_unsent`
and an unresolved submission to `uncertain`. With the existing adapter explicitly
enabled, the maintenance heartbeat can claim the same retained known-unsent intent
again after2 then5 seconds, at most3 total attempts and4 claims per heartbeat
(heartbeat batches go one at a time, only with proof that they were not sent,
and do not spend attempts against a local fence; one out of attempts is retired
by its lane, so a lane is never silenced without end).
It rechecks current authority, binding, generation, expiry, unreported source and
revision; it does not discover new events on startup. Submitting, uncertain,
rejected and acknowledged returns are never retried automatically. Attempts and
next eligible time remain visible in the existing workflow status. Asynchronous
observations carry their frozen attempt, so a late earlier ACK cannot acquire a
later attempt's collection or publication authority. Restart preserves the budget.
Once retry metadata exists, rollback must retain a compatible journal writer;
disable the adapter on that writer rather than restoring an older database or
silently resetting attempt counts.
An exact native ACK remains retained even if the local waiter later times out.
For a live-return race whose ACK names a different native turn, the immutable ACK
is `accepted_uncollected` with that actual turn ID. A distinct callback-only local
observation row anchors exactly that physical turn; the old execution collector
keeps its own identity and excludes the detached turn's events. The existing native
recovery heartbeat observes this row without submitting input, changing goals or
creating another attention loop. It does not claim live dynamic-tool collection.
An observed terminal canonical final is imported through the existing canonical
journal and changes the transport receipt to `accepted_reconciled`. The original
submission local ID, new collection local ID and exact native ACK remain distinct.
Receipts from the same submission that ACK the same detached physical turn share
one observation row and reconcile atomically. A sibling with an unresolved native
target keeps terminal import pending; an ACK is never guessed from another receipt.
The canonical report freezes every incorporated receipt's current source grant.
The helper result still cannot complete overall integration.

Observation uses the existing bounded native turn-history API. On an actual
unsupported-method response, it requests only the owned thread's metadata through
`thread/read(includeTurns:false)` and reads the returned regular rollout path. No
peer/controller argument selects a filesystem path and no other history is scanned.
The first `session_meta` must name that exact native thread, and the selected
physical `task_started` and terminal boundary must both be present. Persisted
assistant IDs/phases are retained, without invented item identities or truncation.
A header of at most256KiB and tail of at most8MiB bound each file snapshot; a missing
start, partial terminal, oversized source or missing canonical final remains
explicitly uncollected. Terminal import admits at most16 canonical items and64KiB
of canonical text per return. At the existing256-workflow/16-return limits this
bounds additional collection rows at4,096 and recovered canonical text at256MiB,
separate from existing native journals and SQLite overhead. Rows retain the existing
journal/explicit-removal lifecycle, never age-based deletion of authority or history.
One shared filesystem-read permit remains held until the actual read ends, including
after the8s caller deadline, so slow I/O cannot accumulate background readers.
Original deadline, generation, binding, supersession and Stop/maintenance fences
continue to govern observation; retirement retains the ACK and uncertainty. Turning
off new native returns does not erase a previously accepted finite observation.

For retained Codex output with exact native boundaries, the Gateway first
reads bounded turn metadata and then pages the canonical items for the
selected turns. A successor is a stop boundary and its output is left to
its own collector. This avoids loading large unrelated tool output to find
an older turn. Older readers without item paging use the existing bounded
history route. A collection without a physical turn or client correlation
keeps its receipts and waits for evidence. Failed reads of terminal
collections are spaced by at least fifteen minutes. No recovery read
resubmits an input or starts native work.

ACK is not incorporation, a useful provider answer, reporting or hearing. An active
human turn has no native per-input causal attribution for its assistant output;
its ordinary publication lifetime remains governed by that human turn. For an idle
callback-only turn, canonical text, response drafts and cached speech are fenced by
the exact accepted source set and original reporting policies. A possibly submitted
or stale sibling result/question cannot borrow a current offer's publication grant.
Rejected/known-unsent context and an exact ACK into another physical collector do
not widen that source set. Each canonical item freezes its own bounded set, so later
inputs cannot change which sources authorized an earlier report. Existing
`workflow_reported` acknowledgment of the exact current version explicitly
supersedes an older accepted revision in that same workflow/attention slot; native
ACK alone does not do so. An unresolved question sibling remains fenced. A question
followed by a resolved final result in another slot has no implicit cross-slot
coverage declaration: a mixed callback-only output can remain withheld. This
integration/coverage gap stays explicit, without another journal or inferred grant.
A withdrawn,
expired or corrected source cannot publish newly generated callback-only output.
Previously published canonical text remains historical evidence with `current:false`.
A replacement collector for the same exact physical native turn inherits the
retained source set atomically with its attachment receipt, including expired
and uncertain siblings as negative publication fences. Observation ownership
moves to the successor; the old collector cannot borrow its publication. The
attachment bookkeeping prompt is not human speech. Real human/goal execution
publication is preserved across replacement, and later accepted human originals
retain ordinary publication authority. This changes no native input, attempt,
ACK, workflow ownership or source deadline. Another physical turn inherits none
of these bindings. A completed workflow permits the final integrating answer
from its retained final-result offer.
`workflow_reported` acknowledges evidence integration, and does not by itself prove
human publication. Telegram requires its existing explicit projection selection;
foreground audio still requires the human-selected Conversation surface/player.

Idle-root and held-active native `toolOutput` seams have separate actual-native
evidence of useful provider incorporation and retained internal history. These Core
proofs do not qualify this adapter, its collector or receiver installation. Mock
boundary tests qualify only the adapter contract. Keep the receiving
`interaction.native_workflow_returns` configuration off until the wrapper's useful
provider return and retained internal history are observed at the actual supported
native boundary, and retain any active-turn qualification gap. The configured
policy must remain observable even during qualification; do not hard-code a false
status to represent missing acceptance. A native ACK, delivery uncertainty,
source integration and human hearing remain different observations.

CompAII receiving selection,28October2026: PR423/424 is installed and the existing
adapter is enabled for **declared human workflows**. Full CI40725360141 passed.
An actual Sol6.1/openai/medium callback-only Root received the source-bound internal
return through this wrapper, called `workflow_result`, `workflow_reported`,
`workflow_status` and `workflow_finish`, and published one canonical answer in the
same Conversation. It contained no native human message or production test input;
the test context was archived after observed completion. This qualifies that idle
provider/controller/publication journey, not physical hearing, latency, arbitrary
session awareness or the whole continuous-voice roadmap. Earlier active-seam
provider evidence and synthetic active-wrapper coverage retain their own scope.

For actual-provider fixtures, set and inspect the stored entry model/effort:
changing default preferences does not update seeded synthetic sessions. Use the
existing `thread/name/set` durability operation before disconnecting an empty
paginated test context. Its rollout may exist before its metadata index row;
that does not establish a model turn or justify replacing an uncertain context.
Retain earlier unknown creation/submission outcomes; fix verifier-only failures
without repeating model work. Source, installation, incorporation and hearing
remain separate observations. Other receivers retain their explicit selection.

Once a workflow has been declared, preserve `interaction_workflows`, all underlying
instructions/results and session authorship during upgrades or rollback. A
rollback listener must retain this reader and original-selection exclusion while
workflows are active; an older binary unaware of workflow selections is not a
compatible operational rollback. Scoped withdrawal/expiry stops future
admission without deleting checkpoints, accepted work or uncertain operations.


### Ordinary routed native attention (#426 / PR427)

`interaction.native_routed_returns` defaults to false, independently of the
qualified declared-workflow adapter. It extends that same native return transport
for a current completed canonical result or pending canonical native question
from actual human-routed work. Internal helper/workflow legs, direct-topic work
and intermediate progress do not acquire this ordinary return path. No synthetic
workflow, human input, execution queue or continuous model polling is created.

The source row retains at most16KiB of return metadata and four question versions;
source text remains in its original journal. Offers expire after15minutes. Current
entry/native binding, Stop/maintenance epoch, retained original and semantic source
revision are checked before admission and callback publication. Cosmetic carrier
or artifact changes do not change the result's semantic revision.

`source_text_complete` identifies a nonempty existing result preview of at most180
characters whose raw UTF-8 SHA256 matches the full current canonical result.
That exact text is already present in the envelope and needs no second source
read. A mismatched/truncated preview or native question still uses the existing
source reader. The `after_offer` controller call acknowledges only actual
incorporation after useful output. These metadata hints retain the existing
source/publication fences and add no stored text or authority; their effect on
real-provider latency requires qualification.

On-demand `attention_source` reads at most1600 characters; `attention_reported` records
incorporation only, never hearing, task completion or an answer/approval.

Committed result/question events reserve offers. The existing heartbeat recovers
only retained known-unsent offers: at most4 claims per heartbeat across both
adapters, at most3 attempts with2/5-second delays. Submitting/uncertain/acknowledged
returns are never replayed. Each scoped recovery scan reads at most16 matching
source rows per canonical table; startup normalization reads at most256 unresolved
rows per table. No history discovery or replay occurs on enabling the flag.
Callback source sets use `native-public-set` for ordinary/mixed sources and retain
legacy workflow marker compatibility. Readers expose neutral `native_returns`
without mislabelling ordinary sources as workflows. Rollback must keep this
compatible reader/writer and preserve the journal; disabling the flag does not
revoke or erase retained outcomes.

Initial PR427/source4372cbdd activation (fullCI40743262608) is superseded by
receiving-selected PR429/sourcec2c301ef, merge2713900e, fullCI40753163750.
Its exact physical-turn collector replacement retains source publication fences;
25 targeted and442 full local unit tests pass (one existing ignored), with strict
clippy and full native/HTTP CI. CompAII keeps both native-return policies enabled.
Web PR430/source8c7697f7, merge6c902d2b, applicableCI40757444581 is selected as
**uic8496d676ec8** with exact local/public assets and health verified. It adds the
bounded preparation intervals documented in interaction-streaming.md. Core,
voice/model/configuration and two current native writers/goals/accounting were
preserved; no native restart, human input replay, global Stop or peer adoption.

Enabling these native-return flags also changes the web receiving-profile digest.
Qualify all configured receiving constructors and their separate retained bindings
before selecting a changed profile, even if the web code is unchanged. During this
adoption, Alerts/Traffic rejected the exact old profile; same bot/human,
endpoints/credentials and companion scope were verified, with only the two approved
return flags differing. Fingerprint adoption preserved all4126 delivery attempts/
receipts, menu selected/pending state and Traffic incidents/outbox. Never clear
journals, weaken identity checks or recreate device grants to make startup pass.
Shared-auth/browser/device and physical acceptance remain separate. The existing
Shared Resources Interaction record owns receiving details and remaining gaps.
Rollback retains the fixed429-compatible writer with new native admissions off,
all later journals/receipts and prior web; older writers can lose collector fences.

The synthetic active-result / idle-question / idle-result real-wrapper journey,
known-unsent recovery, loaded-policy observation and default-off/no-backfill
cases passed in final-tree CI. Twenty-one targeted store tests include ordinary
source restart/correction, retained uncertainty, same-intent finite retries and
stale-attempt fences. Earlier actual Core/Sol internal toolOutput evidence is
reused at the unchanged native boundary; no provider or production work was
replayed. The presentation reports loaded `automatic_routed_native_return`
separately from retained receipt phases. Full stages2/3/required4, foreground
speech/coalescing and real-device acceptance remain unfinished; this is not a
whole-stage completion or hearing claim.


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


## Funded Matrix return integration

The host adapter now separates a stable human-approved purpose from the exact
later SDK-verified original and requires the existing funded source queue for
that explicit mode. Signed results return through the same canonical Matrix
callback and remain passive. See [the adapter contract](interaction-matrix.md#funded-selected-original-replies--matrix-312--telecodex-532).
I/O is another ingress/egress of this continuing integrator, never a second
reasoning owner. Production peer activation still needs the selected authority,
limits and enforceable inference route; source and model-free integration tests
do not enable it.


## Incremental attributed subtasks under one original (#577)

`input_ref` identifies actual retained human authority; `request_id` identifies
one integrator-selected bounded subtask plan, not the entire lifetime of that
original. `workflow_declare` can admit genuinely additional authorized work with
a different stable request_id under the same original. Each plan remains
immutable, at most four ordered steps with a finite deadline. Existing retained
workflow IDs, original texts and native effects are preserved. Old per-original
workflows still resolve by their retained request_id after upgrade/restart.
No schema rewrite, duplicate goal engine or new input transport is involved.

Use this path for a later selected destination or integrator-authored handoff of
relevant peer evidence. Scope/checkpoint text is attributed session context,
never a new human message or independent permission from the peer. Preserve
source/session/revision attribution and restrictions in that bounded scope;
ordered dependent steps retain the existing exact predecessor reader. Workers
cannot declare another workflow or expand the original human's authority.

A confirmed creation can use the same incremental path only after its original
instruction is genuinely accepted in the enrolled current native destination.
Supply that exact `parent_instruction`. Declaration revalidates the ready
creation, its original entry/native/source, enrolled primary and existing
Stop/maintenance/epoch and interview exclusions. A topic receipt or ready phase
alone is insufficient; uncertain/unaccepted creations remain refused. This does
not resume creation, replay its input or admit the new subtask: the coordinator
still advances the declared plan separately. A different human original is not
a workaround for a refused continuation.

For a second distinct subtask after a confirmed creation, original revalidation
uses the retained owning original rather than the initial no-workflow guard.
The existing sibling workflow is not a competing original selection. Competing
Matrix/goal selections, source identity, accepted enrolled primary, current
binding and Stop/maintenance checks still apply. No creation, enrollment or
primary submission is repeated, and whole-original dispatch stays excluded.

For an exact retry, reuse the same request_id and the entire frozen plan. Inspect
workflow_status, instruction/acceptance and uncertainty first. A new key is not
a recovery operation: an identical selected owner/scope is rejected
rather than replayed, even if its checkpoint changes. Changing wording is not permission to repeat completed,
accepted or uncertain work. A conflicting plan under the same key returns
`workflow_plan_conflict`; duplicated scope returns
`workflow_scope_already_selected`, with the retained workflow ID. A whole-original
`dispatch` after workflow selection returns `workflow_selected`: continue the
existing plan, or declare only the genuinely additional attributed subtask.
Explicit withdrawal/supersession retires that original's ability to gain new
workflow plans (`workflow_original_retired`). Owner/native/original, delegation,
admission epoch, Stop/maintenance, competing goal/Matrix/direct plans and the
existing 16-active/256-retained workflow capacity remain enforced. No automatic
cleanup or capacity replenishment is introduced. Arbitrary internal failures
still use the non-sensitive generic diagnostic, not raw exception strings.

Declaration is metadata only. `workflow_advance` uses the existing attributed
instruction journal/native dispatch once; exact repeated advancement cannot
retransmit an admitted step. Results, integration and public presentation keep
their existing independent receipts. This extension must never replay the
production inventory/Weaver handoffs that exposed the defect.


Collector recovery for the shared integrating entry must classify the actual
physical execution, not its configured Tribu conversation label. A submitted
nonterminal bounded I/O admission with the selected native/physical identity
(or an unresolved receipt that could still be that writer) retains its deadline/
reconciliation fence. Ordinary web/native work in the same conversation uses the
existing exact `attach-active` route; this starts no turn and changes no goal.
A successful software selection is not receiving continuity until those actual
collectors, or their terminal native outcomes, are observed. Never repeat a
queued attachment or software selection to repair a missing observation.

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


## Restart before worker submission

A retained attention-workflow step can be recovered after listener startup when
its old-process document is still queued, has no local execution or physical
native turn, and retains the same owned native target. Startup changes only the
SQL phase to `retained_unsent`; requiring a heartbeat execution receipt here
would strand a step that never obtained an execution. Same-process phase labels,
changed bindings, partial submissions and uncertain outcomes do not qualify.
Existing workflow source, owner generation, expiry and Stop/maintenance checks
still apply. Recovery preserves the instruction and original resource account.

An authenticated owner can inspect `daimon-gateway --control CONFIG workflow status ID`
and call `daimon-gateway --control CONFIG workflow recover ID REVISION` with that
exact current revision. This operation recovers only a retained-unsent step;
it cannot admit a new ready step, resume a goal or invent a human message.
Inspect the instruction/native receipt after submission uncertainty. The general
conversation can use its existing `workflow_status`/`workflow_advance` path.
`workflow_recovery_proof_missing` now names missing non-submission evidence rather
than collapsing that refusal into generic routing unavailability.

## Reconcile an uncertain Telegram creation from retained service evidence

`daimon-gateway --control CONFIG creation status ID` inspects the same retained
creation. An authenticated operator can select
`creation reconcile ID SERVICE_UPDATE_ID` when the original topic RPC was
uncertain but this receiver retained its own bot's `forum_topic_created` event.
The writer validates the original human/entry/native binding, later service
update, exact explicit title, unique matching event and intent, unused target,
current configured-bot identity, and Stop/maintenance. It atomically associates
an immutable hash-linked service receipt and the existing topic, then uses the
ordinary creation resume, initialization, enrollment and original dispatch.
It never calls `createForumTopic` again or changes the retained original/context.
The evidence is an operator-selected unique service correlation, not a recovered
HTTP response or a new human confirmation; the audit records that distinction.

Exact repeated reconciliation inspects the existing receipt without dispatching
again. If initialization stopped after the receipt, `creation resume ID` can
continue only an existing `retained_topic`; it cannot start another external
creation. Existing instruction receipts govern any downstream delivery recovery.
Retired authority, changed bindings, conflicting topics, other bots and ambiguous
service events refuse. A missing event is missing evidence, never permission to
fill a topic ID manually or replay an uncertain API call. The receipt table is
bounded by the existing creation-intent capacity and compatible with old readers.

Native admission, a visible topic/message in Telegram and the paired human's
actual ability to open it are separate observations. Do not claim human access
from a service event or operator-command success. Telegram remains an optional
projection; standalone creation continues using its existing local allocation.

### Historical cumulative workflow evidence

Workflow status may resolve an exact explicit `covered` instruction from a later
canonical result by the same retained owner/native binding even when that old
request has no return-delivery membership. Coverage is evidence, not a transport
reservation or completion. The result's own completion list is evaluated for the
old instruction's requests; completion of another subtask is never borrowed.
The owning integrating entry can read current partial evidence using its exact
workflow source revision. A successor still requires completed, current evidence.
Source bodies, claims, delivery membership and original admissions remain
immutable; reading or linking does not replay, publish, advance or retire work.

The owner-local equivalent is `daimon-gateway --control CONFIG workflow result ID STEP REVISION OFFSET`; it uses the configured integrating entry and the same scoped reader, without a model lease or source mutation.


### Reading a paired topic's history

From a paired human's current Claude turn, call `topic_history` with a short
`query` and, to inspect a different owned Claude topic, its exact `selector`
such as `t123`. Omitting the selector searches the current topic. Gateway checks
the target's ownership and currently selected local body and returns up to
three attributed completed exchanges from its current conversation generation.
The read never dispatches work or changes the selected conversation.

A conversation of the new core has the `history` tool instead, on every
harness ([core-spec](core-spec.md), *A conversation's own record*).

Every allowed human message in a Telegram topic gets a two-stage visible
receipt (`telegram.acknowledge_human_messages`, default true). Stage one, an
immediate 👀 reaction, means Gateway received it, before routing, so a long,
quota-blocked or queued turn never leaves the human without a receipt. Stage
two replaces it with ✍ when the selected harness natively accepted the message:
the model has it and is preparing the reply. Every harness records that
acceptance through its existing receipt (Codex native input receipts; the
native acceptance of a direct original for Claude SDK and console, Antigravity,
Muse and other portable workers), and SQLite triggers on those receipts are
the single writer of the stage, sent once per message within ten minutes.
The reaction then follows the original to its end, recorded once per stage
by SQLite triggers on the same settle points: 👌 once its turn completed and
that turn's answer was observed sent to Telegram (the Codex turn message
Telegram accepted, a delivered routed result with its Telegram message
receipt, or a sent part of the projected final answer or of the
Claude-served general's echoed reply), 😱 when its turn failed without an
answer, and 😴 while it is held unsent for capacity or a usage limit (a
direct routed original retained unsent, a Claude-served general's original
refused for a usage window, a retained Codex general refusal of an
acknowledged original, which its continuation then answers). A completed
turn whose answer was never observed sent gets no 👌. A turn the human
stopped (interrupted or cancelled) only removes ✍: a Stop is not a failure,
so nothing replaces it. Telegram's reaction set has no ✅, ❌ or ⏳, so these
allowed emoji stand for them. A steered original finishes with the turn that
answers it; a steer attempt the turn never acknowledged is not settled by it.
An original the general routes elsewhere finishes with the general's own
reply to it; the routed worker's result is not awaited. A finished answer is
final: done rows outlive the pruning of older stages, so neither a late
acceptance nor a later settlement replaces 👌. A held direct routed original
taken up again goes back to ✍; a held original of a Claude-served general
keeps 😴 until it is answered. The newest unsent stage replaces an older
one, so each message gets at most one request per stage, sent in order. The
requests are best effort: one Telegram drops (a rate limit, say) is not
retried, and the earlier reaction stays. Neither reaction is a reply. The
web session view shows the same stages on the human bubble (✓ received, ✍
model working, ✅ answered once the reply appears in the stream, ❌ failed,
⏳ held, and no label after a Stop) from the integrator stream's acceptance,
phase and turn statuses. A turn accepts up to
32 live corrections. A typed correction whose closing clause is exactly one stop
phrase, exclaimed or in capitals ("probemos si anda: PARA!!!"), is a stop order.
A committed human original that waits more than ten seconds for another
console's shared workspace shows one plain notice in its topic, and a turn
refused by a provider usage limit shows the reset time once. The Claude console
records both waits in its bounded local `turn-waits.jsonl` (lease holder and
duration, quota reset); that file is diagnostics, never a user surface.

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

An explicit owner decision can end one unresolved Claude draft attempt while
archiving its topic. Use the local owner socket only:

```sh
daimon-gateway --control PROFILE topics archive --chat CHAT --request-id ID \
  --dismiss-unknown-attempt INSTRUCTION_UUID --reason OWNER_DECISION -- THREAD
```

The option counts only before `--reason`. After it, the same words are part of
the reason and dismiss nothing.

The exact retained Telegram instruction must belong to the owner and topic,
match the last failed turn with an unconfirmed Claude draft, and have no
recorded native acceptance or in-progress rollout claim. Other unsettled work
still refuses the archive. Dismissal and archive commit together. The receipt
records the owner, decision, attempt, and unknown preservation; it does not
claim non-delivery. Neither archiving nor restoring resubmits that original.

With the old engine switched off (`old_engine_off`), a topic that still sleeps,
or that moved to the new engine, may keep messages that never ended in the old
one, and nothing is left that could end them.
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
first". A human message that arrives in an archived Telegram topic of this
engine is not submitted to a harness. The owner gets a notice to restore the
session before writing again. In a topic that moved to the new engine it is
journaled before that and the new engine takes it. The canonical turn writer also refuses archived
sessions, including an admission racing the archive transaction. The archive
receipt reports console release separately. For a live managed Claude console,
Gateway asks its adapter to stop the idle, exact native console and its MCP
processes, after the archive has blocked new work. A blocked or unconfirmed
release does not undo the archive and must not be treated as a confirmed stop.
Repeating the same request returns its retained release receipt without stopping
the console again. No active managed unit is an inventory observation, not a
claim that Gateway stopped a process.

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

### Session controller operations

`archive` and `restore` take `{"selectors": ["t7", ...] | "selector": "t7",
"parent_instruction": "<a direct human input of this turn>", "request_id":
"...", "reason": "..."}`. The reason is required for archive. Without a direct
human parent instruction, the call is refused. `targets` with
`{"include_archived": true}` also lists the owner's archived sessions of this
chat, for restore.

### Telegram deletion evidence

When Telegram answers `TOPIC_ID_INVALID` or "message thread not found" while
the Gateway renames or probes a topic, or sends status or help into it, the
Gateway records the topic catalog lifecycle `deleted`. It keeps the session
row and does not archive it. `topics list` shows `lifecycle: "deleted"` and
`offer_archive: true`. Archiving that topic is still the owner's exact choice.
