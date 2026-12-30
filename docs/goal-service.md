# Shared goal control and transient recovery

Owner: [Telecodex #297](https://github.com/AlterMundi/telecodex/issues/297).
The human delegation/proposal in that issue selects a shared backend capability,
not a Telegram command handler, UI-owned timer or second native goal engine.

Paired Claude topics use Claude Code's native `/goal` commands. An explicit
status or clear command may resume the last exposed session in the same
authorized scope after an uncertain turn. The command has its own receipt.
Reading or clearing the native goal leaves the original input and its outcome
available for reconciliation. This path uses Claude's own evaluation loop.

The pinned native interrupt fixture runs one actual Claude evaluation against a
disposable loopback provider, interrupts the next iteration and reopens the
same native session. Claude returned a successful terminal envelope with empty
result text, along with the exact cancellation receipt for the queued correction.
A standalone `/goal` returns the same active condition
without any provider request, with status `not yet evaluated`. The next real
input continues the work and invokes the evaluator again. This confirms
condition persistence and a reset of the native evaluation baseline. An
interrupt followed by a status query is therefore insufficient evidence for
durable pause, cumulative accounting or a native resume operation. Keep the
native objective intact and attach any portable accounting to the existing
goal service and its exact execution receipts.
[Claude goal restoration contract](https://code.claude.com/docs/en/goal#resume-with-an-active-goal)

## Implementation checkpoint

The first implementation slice retains native failure evidence in the existing
backend SQLite store. `thread/goal/updated` supplies the blocked goal and its
actual causal `turnId`; a terminal `turn/completed` failure supplies its structured
`error.codexErrorInfo`. Receipt order may vary. Only the same observing human, current owned
session, native thread and physical turn join. Duplicate observations retain the
same record; conflicting evidence is rejected. Rebinding hides old evidence from
the current receiver, preserving it as history. A new session owner never
inherits or joins the previous human's goal/error evidence. Reads include their
actual native binding; goal inspection requires its already-observed binding. No goal or native history is
rewritten. Existing read-only collection can recover the terminal-error half.

`serverOverloaded` is the initial classified capacity cause. Matching words in a
message, `blocked` alone, quota, authentication errors and unknown classifications
are insufficient. A linked cause is historical evidence, not a current goal
revision or permission to act.

The existing authenticated presentation result includes one compact
`goal_failure_evidence` summary per current entry/enrolled target, schema
`telecodex.goal-failure-summary/v1`. Detailed inspection uses
`historical_failure_evidence` in `goal_inspect`, schema
`telecodex.goal-failure-evidence/v1`: at most sixteen observations, an explicit
`more` flag, bounded goal/error previews and full evidence retained privately.
A terminal Codex `usageLimitExceeded` is reported as `subscription_quota`
in historical evidence. This classification leaves automatic recovery eligibility
unchanged. The native reset arrives in a separate account-scoped notification,
so historical turn evidence carries no reset synthesized from that notification.
Aggregate presentation never multiplies full objectives/provider details across
targets. A separate `recovery` projection distinguishes retained authority,
configured settings and current scheduler phase; historical failure evidence
does not stand in for a current native revision. Unavailable is not idle or recovered. These reads have
no native mutation, inference, Telegram request or lifecycle effect.

The implementation extends retained controls with revocable owner-installed
human delegation and receiver-attributed daimon execution, plus a model-free
scheduler, safe sustained-incident outbox and receiving status. Qualification
and deployment are separate; existing deliberate pauses remain untouched.

## Retained delegation and shared client contract

The existing authenticated owner gateway accepts `goal delegation`,
`goal delegation set JSON` and `goal inspect CHAT TOPIC`. The CLI forwards them
through `daimon-gateway --control CONFIG goal ...`. Use the named executable and
profile selected by the receiving service. The command connects to its existing
owner socket.
The authenticated gateway supplies the human scope; JSON cannot select another
human. A grant records an actual delegation source and the installing owner
principal, rather than fabricating human speech or a Telegram update.

The bounded update is:

```json
{
  "request_id": "a caller-retained UUID",
  "expected_revision": null,
  "source": "the actual retained human delegation record",
  "scope": "owned_sessions",
  "agents": true,
  "recovery": true
}
```

First installation expects no revision. Later changes require the exact current
revision. Reuse the request UUID when inspecting/retrying the same update;
changed arguments are rejected. Retrying an earlier grant after revocation returns
its historical receipt and current grant, never reactivating the older revision.
Turning `agents`/`recovery` off revokes that principal. Grant storage survives
restart and stays isolated by authorizing human and current session ownership.
The recovery flag is retained authorization; backend settings and per-session policy also constrain execution. Publication of this draft has not activated any receiving installation.

An effective agent grant exposes only `goal_inspect`, `goal_prepare`,
`goal_execute` and `goal_status` through the existing live native controller.
It does not grant routing, Matrix, arbitrary original-input access, or global
Stop. Targets are current owned native sessions, selected by `self`, exact title
or stable `tID`; ambiguous matches require clarification. The actual current
native execution must prepare/claim the intent. Intents retain that author,
executor, target binding, native revision and delegation revision. Revocation,
rebinding, newer direction, Stop or maintenance invalidate stale admission.

Omit `input_ref` for a daimon action. Delegation supports objective edit, pause
and resume of an existing goal; budget changes, start/clear/replace and invented
human follow-up are outside this grant. Unsupported proposals retain the existing
integrator confirmation route, while ordinary work executions cannot acquire
that role. Delegated native controls use `origin=automatic`; actual retained
human commands keep `origin=user`. Linking a delegated continuation preserves the
latest actual human-selected return surface. It never inserts a dummy original
or return selection. The receiver still distinguishes metadata/work admission,
uncertain ACK and useful completed work.

## Optional Telegram transport

`[telegram] enabled = false` starts the same backend and authenticated owner
socket without resolving Telegram secrets, `getMe`, command registration,
polling, typing, draft/placeholder creation or publication recovery. Native and
private artifact retention remain independent. The disabled adapter rejects
operations rather than fabricating delivery receipts. Other explicitly configured
adapters retain their own settings; turn them off if a deployment needs none.

An identity actually observed by an earlier enabled run can label retained
Telegram originals; a fresh backend does not invent a bot identity. Conversation
originals remain usable when historical Telegram provenance is unavailable.
Existing databases, offsets, native bindings and return selection are preserved.
Re-enable the adapter to use its existing transport, without replaying uncertain
inputs. With Telegram enabled, bootstrap still requires actual `getMe` success.

`interaction.telegram_ingress=false` disables only integrating capture. It does
not disable the whole adapter; use `telegram.enabled=false` for the independent
app/Realtime qualification. Tests cover credentialless configuration, actual
backend startup/owner socket, zero manufactured inputs and a disabled client
that rejects all operations. Passing these tests is not yet the end-to-end
native goal recovery journey required below.

## Model-free recovery implementation (under qualification)

Recovery shares the same control-intent ledger, single-flight claim, native
conditional activation, invocation context, write-boundary retention and actual
collector settlement as delegated controls. It does not create a second goal
engine or replay the failed input/tools. A generic agent cannot claim a
backend-owned recovery intent and impersonate that worker.

A blocked notification captures its actual physical turn, current delegation,
owned session/native binding, Stop epoch, command generation, per-session policy
and capture barrier. Only a later/equal matching terminal `serverOverloaded`
observation creates one durable job in the same transaction. Either receipt order
works. A grant installed after an earlier block does not backfill or revive it. Native
block timestamps have second precision; equal-second ordering cannot prove prior
delegation, so those delayed observations remain ineligible.
Missing causal block context remains unqualified; periodic terminal-history reads
cannot invent the missed association.

`[goal_recovery]` defaults to `enabled=true`, `interval_seconds=60`, `batch_size=4`.
Those defaults create no human authority: effective retained `recovery=true`
delegation is required. The loop starts with the backend, reconciles at startup
and periodically, and receives event wakeups independently of Telegram and model
availability. A backend settings disable or an owner-installed per-session policy
can stop automatic attempts. `goal recovery set JSON` accepts `request_id`,
`target`, `expected_revision` and `enabled`; target ownership and policy CAS are
checked. The per-session setting and backend settings are inspectable in recovery
state; source defaults never override a retained receiver opt-out.

Initial fallback delay is thirty seconds. Consecutive capacity failures caused by
the acknowledged recovery continuation retain the same episode and exponentially
increase delay to a thirty-minute base, with stable ±10% jitter. Restarts and
duplicates preserve timing. A completed/returned continuation or later independent
control resets the episode. There is no arbitrary retry-count lockout. The native
terminal error currently supplies no Retry-After value; none is invented.

Before preparing a conditional control, the backend observes the actual native
snapshot/revision, readiness and latest terminal turn. It requires the same
blocked definition and causal failed turn, with budget remaining. The opaque
native revision is frozen in the existing plan; a subsequent revision change
rejects admission instead of refreshing the plan. Usage/accounting timestamps are
not treated as new goal definitions. At claim and the native write boundary,
recheck current ownership/binding/delegation, latest goal generation, later
captured human input, active/pending work and native questions, per-session policy,
Stop epoch and maintenance. Explicit pauses, clears, edits, replacements,
completion and exhausted budgets take precedence. Read-only `/status` does not
become another goal command. A later direct `/stop` supersedes recovery.

The durable job distinguishes waiting, claimed, submitted, acknowledged,
returned/native-completed, failed-again, superseded, rejected, partial and
uncertain outcomes. The exact matched native control receipt updates it in the
same transaction. A queued/claimed attempt interrupted before its write boundary
can wait and retry its frozen plan; submitted/unknown effects are never replayed.
Native return observations remain distinct from native acceptance, goal completion
and human receipt. Routine capacity retries do not produce one control/failure
message each; their structured evidence and actual output remain retained.

Attempt receipts are retained separately, while the inline previous-outcome view
is bounded to sixteen records. Duplicated receipts do not shift retry deadlines.
The per-target shared presentation and owned topic inventory project recovery
state and the next eligible check; this is not a guarantee that admission will
occur then. Sessions, Telegram status and the activity companion render the retained state
and relative next check. These labels do not infer recovery from acknowledgment. Existing goals, active work and deliberate pauses have not been
changed by source development.

## Sustained incidents through existing Alerts

The Gateway tells what goes wrong in a loop of its own (`src/app/alert_loop.rs`,
`[alerts] interval_seconds`): the standing identity, repeatedly failing topics,
topics nobody opens, untaken mail, Heartbeat lanes and these goal incidents. It
does not depend on goal recovery, which may be disabled. Its service is
`[alerts.service]`; an installed `[goal_recovery.alerts]`, the earlier place of
the same keys, is still read, with goal recovery's interval. Both at once are
refused at start.

The optional `[alerts.service]` selects one human, producer, receiving scope
and opaque resource reference plus an operator-owned argv adapter. Its default
threshold is 600 seconds. There is no separate service, model, Telegram consumer
or notification per retry. `scripts/goal_recovery_alerts.py --config PRIVATE_JSON`
reuses the maintained loopback Alerts client and closed v1 schema. Private JSON
contains `base_url`, `token_file`, `producer_id`, `receiving_scope`, `resource_ref`.
The token file and config must be regular owner-only files; symlinks are refused.
Provision a dedicated publish-only producer grant for the selected scope; do not
borrow HMK, traffic or another daimon's credential. Core installation and producer
adoption follow Daimon Alerts' maintained operator runbook.

Each failure episode retains one immutable open projection and, after matched
native completion or explicit retirement, a separate resolution revision. No
objective, transcript, raw provider error or native ID is published. Alerts treats
`phase`, `source_at` and the incident/resource/operation/scope identifiers as
immutable provenance across revisions. Resolution preserves them and changes
`processing_state`, summary/action and update time; runtime retry progress stays
in the separate recovery projection. Unknown
native effects remain open. Retirement explicitly does not declare provider
health. A recurrence after actual return uses a new episode. The backend's
SQLite outbox commits exact content before HTTP, preserves service acceptance
and its uncertainty across restart, and prevents resolution overtaking an
unconfirmed open upsert. The finite helper has one eight-second deadline and
bounded input/output. Repeating identical incident upserts is supported; that
rule never authorizes a repeated Telegram delivery claim or native execution.
Alerts reads, delivery and acknowledgment do not resume goals or paid work.
Receiving delivery uses the existing supervised bot adapter with the app closed.
A missing/unavailable Alerts producer does not block native recovery.

## Client projection and qualification still required

Project waiting-for-provider, next attempt, submitted continuation, accepted turn,
uncertain result, actual recovery and disabled/superseded state through the same
backend. Realtime must work with Telegram ingress disabled and no Telegram
interaction. No author-model availability is required to recover provider capacity.
Use existing Alerts for sustained incidents with deduplicated receipts; not every
attempt is an alert. Delivery or acknowledgment never authorizes recovery.

Required qualification includes a real receiving-native conditional-control
journey and deterministic multi-session failure cases; controller/client authority;
restart, races and uncertain ACK; explicit pause/Stop/edit/clear/completion/budget
precedence; and the same independent-app/Realtime journey with Telegram disabled.
Then qualify the Telegram adapter against the same service. Preserve deliberate
receiver overrides and publish/update the maintained skill and receiving records.
Do not claim installed/adopted receivers from a source publication alone. No new
Codex patch, global Stop or change to another daimon's installation is authorized.

## Current evidence and receiving adoption

Coherent head `bf62084` passed all jobs in CI40372232887, including text/audio
Rust checks, durable scheduler/delegation native-wire journeys, dashboard and
activity tests. Those deterministic capacity failures use a synthetic native
peer; they do not claim a real provider outage. The later exact-accepted,
completed-lifetime pending-input correction passed focused independent review.
Missing ACK and open/transferred/boundary collectors remain fenced.

Receiving-native qualification used Codex0.163.0 and Luna low with Telegram
fully disabled and no Telegram credential in the tested backend. An actual live
execution lease prepared/executed the attributed automatic-origin continuation;
the matched native turn returned useful output and completed the same goal,
preserving objective, budget, creation identity and cumulative accounting, with
no fabricated ingress. The test driver exercised that real lease; this does not
claim that the model independently selected the operation. The verified binary
source tree was bf62084. Its native writer is unchanged by the later pending-input
and Alerts provenance corrections.

A separate old-to-new real-native listener handoff passed: the existing writer
survived disconnect, exact collector attachment created no duplicate turn, and
the original result returned once with goal accounting retained. Both journeys
used only isolated fictional enrollment, not existing human work. Fixture
preparation failures were retained and corrected without reseeding the target
goal or replaying a submitted continuation.

The actual scoped Alerts core accepted an open qualification projection and
its resolution after preserving immutable provenance. That check exposed and
corrected the earlier changing-phase resolution bug; the HTTP fixture now
checks the same provenance invariant. Final-head checks and receiving runtime
adoption remain separate from these retained results.

A real human-selected blocked Realtime conversation is deliberately retained for
later rescue acceptance. It is not resumed as a deployment or test convenience.
No global Stop was authorized. Changing a peer installation requires following
the applicable operator direction and resolving its current host through the
maintained receiving map.

Before capability activation, update the maintained shared skill and context used
by all affected CompAII sessions; publish through AlterMundi/Skills. Capability
publication, local installation, receiving adoption and actual use are separate.
Do not claim that existing sessions or other daimons learned a capability merely
because this draft describes it.

## Integrating entry and dormant receivers

Goal selection includes the integrating entry through `self` or its exact `tID`,
without making that entry an ordinary routing destination. An owned integrating
session uses the same conditional revision, source/delegation and accounting
checks as a work session; a blocked goal is edited before explicit resumption,
never falsely completed or replaced to clear an unfinished-goal refusal.

A cached receiver channel is not an active native writer. When no attached
subscriber exists, metadata controls refuse an actual preparing execution
(the receiver's active cancellation slot), but a dormant channel can use the
existing conditional metadata RPC. Native revision/admission checks still apply;
uncertain receipts, preparation, Stop and maintenance fences do not authorize
independent retry. Check live admission, not only map membership or native idle.

## Prepared owner-scoped maintenance bridge

This source adds an owner-console bridge for the human-selected per-session
maintenance route (DaimonApp #375). It is separate from global Stop, ordinary
model-turn goal controls, heartbeat and native lifecycle adoption. Source
qualification does not select a receiving binary or authorize a live pause.
Matrix retains Core selection/adoption and the decision whether a particular
running turn can be interrupted. This bridge never interrupts a turn.

Use the existing authenticated gateway, `daimon-gateway --control CONFIG goal
maintenance ...`. No new socket, login, provider, background coordinator or model
lease is introduced. Commands are `prepare JSON`, `status UUID`, `pause UUID`
and `restore UUID`. The same restore command also reconciles an expired
`restore_unconfirmed`/`restart_unconfirmed` marker by reading the actual native
snapshot. It settles metadata as `superseded` only when both the transaction and
restoration-admission windows expired, an acknowledged owned pause exists, and
the fresh definition revision differs from both the original and paused
revisions. It never resumes, edits or replays a native control, fabricates an ACK,
or erases the original uncertain receipt. Usage-only, unchanged, unavailable,
wrong-binding and potentially in-flight cases remain uncertain.

After a failed/expired maintenance, inspect its existing status and invoke this
same supported restore/reconciliation path before preparing another transaction.
Do not repeat pause/resume or rewrite database rows to remove a stale conflict.
A later goal revision can make the old conditional authority obsolete without
proving what its original uncertain operation did. This closes the transaction
metadata rather than adding an approval or another maintenance workflow.

Only the actual owner gateway installs the transaction;
model controller capabilities do not grant this owner operation.

A prepare request contains `request_id` (caller-retained UUID), `source` (actual
retained human instruction reference, never invented speech), `entry`
(`chat_id`, `thread_id`), absolute Unix-seconds `deadline`, and `targets`.
Each of at most four targets contains `target`, exact public `binding` from
`goal inspect CHAT TOPIC`'s `target_binding`, and its exact native `snapshot`.
Preparation verifies the unchanged native definition revision and goal identity,
accepting only monotone usage since the caller's observation. Token/time usage may
advance while a live turn runs; this is not a changed goal or another approval
boundary. Accounting regression and changed definition/status/budget still refuse.
The captured observation and actual acknowledged pause/restoration receipts retain
their accounting; no counter is rewritten or reset. Preparation then
retains the owner, approval reference, entry/target incarnation, admission
epoch, goal-command generation, complete goal definition, opaque native revision
and accounting **before** any pause. A request ID cannot select a different plan.
The source reference is an owner assertion under the existing authenticated
owner authority, not a separately verified human-input capture or new delegation.
The caller must retain the actual approval and observation evidence.

The deadline must be at least `60 + 40 * target_count` seconds ahead and at most
300 seconds ahead. One finite backend continuation is armed durably before
pausing; repeated commands cannot arm another. It begins restoration early,
reserving `10 * target_count + 40` seconds of the selected window. Restoration submits each independent collector without waiting for another target's native ACK. The per-target journal CAS allows disjoint settlement while refusing duplicate/stale writes on the same target. Serial metadata observations retain their10second timeout; native admission retains its20second deadline. The existing conditional metadata RPC and context-aware continuation collector
retain their native deadlines, and admission checks leave additional time
for restoring acknowledged pauses. The whole transaction is journaled in the
existing database, at most 64 records of 256 KiB; capacity refuses further plans
instead of deleting evidence. Preparation is limited to 64 KiB so matched
pause/restore receipts have space within the retained record bound. No media/history copies or unbounded receipt list
are created. Keep unresolved transactions; finished records can be retired only
through an explicitly selected owning retention operation (none runs implicitly).

Pause is a native conditional status write with `origin=automatic`; the
interpreting turn may finish. Already paused, blocked or completed goals are
preserved. Only an acknowledged operation-owned pause supplies restoration
revision authority. Restore compares that exact revision and definition, current
owner/binding, goal-command generation, admission epoch and Stop/maintenance
fences before another conditional write. It restores the same goal through the existing context-aware continuation
collector (`conditionalActivate`), with fresh invocation context and no objective,
budget or accounting replacement, synthetic human text or separate turn
start/steer. Direct status-only resume is deliberately avoided: native active
status can start idle work with an expired invocation context. Admission expires
20 seconds after each restore is queued, so a delayed collector cannot later
start work under an old maintenance request. An acknowledged goal and native
work admission are separate from useful incorporation, completion or hearing.

On backend restart, interrupted markers are reconciled synchronously before
the owner socket accepts new commands. One recovery pass then restores only
the captured pending transactions, with the socket available to their fresh
controllers. It restores acknowledged unchanged pauses immediately; it does not
wait for or extend the old deadline. Native submission markers without matched
receipts become `restart_unconfirmed`. A lost ACK, unknown response, later human
goal decision or binding change never becomes inferred restoration authority.
No automatic write retry occurs. `restore_unconfirmed`/`pause_unconfirmed` and
native failures remain explicit for the owner; an unavailable backend cannot
provide a hard wall-clock restoration guarantee. Source qualification must not
be described as reserving native maintenance or guaranteed recovery during an
outage.

`restore UUID` also closes never-paused targets, allowing the owner to defer or
finish adoption early. Later native decisions are `superseded`; prior paused or
blocked targets remain `preserved`. The journal sends no separate message or model turn. Restoration carries an
owner-service resumption notice in the SAME native conditionalActivate
application context, for attached and dormant collectors. It identifies the
retained source and maintenance operation, preserves original goal scope, and
never uses the exact-human-follow-up channel. A matched native activation records
notification_admitted=true; known-unsent is false and uncertainty stays null.
notification_delivered remains false: native context admission does not establish
model incorporation, useful work or human hearing. The integrator reports the
observed outcome to the human without creating another notification workflow.
Core maintenance, actual resume/continuation and those notifications are outside
this dependency's source-only qualification.

Qualification: `cargo test --no-default-features scoped_maintenance` and
`tests/scoped_maintenance_io.py` exercise private synthetic SQLite/native peers
through the real owner socket. No real session, provider or service is operated.

## Expired explicit preparation

An expired, never-claimed explicit intent can receive one fresh 900-second
submission window, including when startup retained that preparation as known
unsent. From the owning integrating controller, inspect the target
and call `goal_prepare` with the original input reference and exact retained
binding, plan and reason. The observed goal revision must agree, and a later
command, changed binding or withdrawn original prevents renewal. The control
ID and prior deadline are retained. The prepare does not mutate native state.
Read the renewed control, then use `goal_execute` for that same ID.

## Oversized legacy start recovery

Native objectives are limited to 4000 Unicode characters; retain detailed task
requirements in their existing attributed context and reference them from a compact
objective. `goal_prepare` validates the limit before retaining a new intent.

For a legacy start with a retained terminal native -32600 rejection specifically
for that objective limit and no native receipt or replacement effect, inspect
`goal_status` and a fresh `goal_inspect`. Reuse `goal_prepare` with the same
original `input_ref`, selector, inspected binding, action, expected snapshot,
budget and follow-up. Only the compact objective and explanatory reason may change.
One correction is retained under the original control ID, preserving the full
failed plan/result, source, original deadline and attribution. The corrected
interpretation has one fresh 900-second submission window; it may outlive an
expired rejected interpretation, never a later command or changed binding.
The phase becomes known_unsent;
execute that same control ID through `goal_execute`, then read actual outcome.
No native mutation occurs during correction. The receiving interpreter must own
the original; a helper cannot borrow its controller lease. Later direction,
expiry, changed binding/revision and Stop/maintenance still refuse execution.
Other rejected, uncertain, partial or acknowledged outcomes remain immutable.

### Collector continuity across native idle checkpoints

The ordinary shared-native collector reads the effective per-thread
`goals.continuation_idle_seconds` policy through `config/read`. Its continuation
wait is that checkpoint plus the existing30-second transport grace (at most330s
under the native300s policy bound). Thus the selected45s idle checkpoint retains
the collector for75s. Other threads retain their own policy. Missing metadata
keeps the legacy30s grace and emits a warning. This changes no goal, deadline of
bounded work, native continuation, input or accounting. A collector timeout
remains observation failure; inspect the actual writer and use exact supported
attachment, never replay its original.

Owned heartbeat collection instead ends at its exact physical terminal, after any
already-written internal-return acknowledgment. An active ordinary goal remains
active and may continue independently; its idle checkpoint cannot keep the finished
heartbeat collector waiting or turn a completed result into a collection timeout.
This releases local collection only: no goal mutation, continuation kickoff,
allowance extension or input replay.

When that ordinary goal starts after its idle checkpoint and no local worker
remains, the existing selected heartbeat source tick may attach its exact live
physical turn. This requires current source generation/purpose/binding, explicit
observed native contention and an active goal. The existing attach-active path
revalidates physical identity, local admission, Stop/maintenance and newer human
work. It sends no input, activates no goal and reserves no inference allowance.
No separate observer or timer is installed.


### A goal request made directly in a work topic

The general conversation can prepare a control for that same topic with the
original Telegram update reference after receiving its exact first-hop
coordination request. The Gateway validates both owned native bindings and the
retained acceptance receipt. A forwarded or session-authored note alone gives
no authority. The exact original is reserved once and a withdrawn handoff or
changed binding prevents submission. Goal preparation remains metadata only.
The owning conditional writer still checks the inspected native revision.
## Revalidate an armed Claude continuation

When a previously armed return is pinned to a legacy worker fingerprint, an
owner can use `quota continue-armed INSTRUCTION AUTHORIZATION_UPDATE` on the
local Gateway socket. Supply the exact unclaimed armed instruction and the
paired human's fresh retained Telegram authorization. The command checks the
selected subscription's renewed allowance and preserves the arm, its exact
native session and scoped returns. The worker must prepare that exact session
and scope before the prompt can be submitted. The operation claims only one
continuation. It does not reexecute the interrupted original.

The paired human can steer that continuation after Gateway journals the exact
native writer. Corrections follow the ordinary native receipt rules. The
continuation's private output keeps its original audience.

A live quota continuation can read its topic's retained requests and canonical
results once the pinned Claude session is bound. Those reads use the current
owner, generation and active continuation claim. Reading a result in this turn
does not start a helper, dispatch a return or establish new delegation authority.

## Live Claude console control

A paired human can send `/goal pause` or `/goal clear` to the topic that
owns a running Claude console goal. This path requires the active worker
to negotiate `liveGoalClear`. Gateway correlates the retained original,
turn binding, native session and selected condition before sending the
control. A fresh native clear sentinel confirms the outcome. Gateway
retains the paused condition on the original's receipt and publishes the
confirmation while the current response can still finish.

The scoped `goal` operation can also admit pause or clear from a
paired-authorized portable execution, including a request to its own topic.
Admission returns immediately. The writer publishes the verified control
receipt as an attributed result for the requesting session, with the
request's original visibility.

The signed foreground qualification can exercise this path against an
actual disposable Code Mode console. Select
`FOREGROUND_TEST_CLAUDE_LIVE_CORRECTION=clear` with the existing
`CLAUDE_TEST_LIVE_CONSOLE_WORKER` and `CLAUDE_TEST_LIVE_CONSOLE_PROFILE`
bindings. Run once with `FOREGROUND_TEST_TELEGRAM_TOPIC=1` and once with
Telegram disabled. The fixture requires the selected session's native mode,
one visible pause receipt while Claude is still working, and eventual
settlement of that same turn.

A reattached collector reads the resident worker's recorded negotiation and
written controls before admitting another one. An unconfirmed write remains
retained without another submission.

On a routed topic, an explicit paired `/goal resume` uses the confirmed pause
in the same native session, scope and conversation generation. Gateway keeps the
original command and rechecks the pause receipt before exposing the retained
condition to Claude. A later goal mutation, including one whose effect is
uncertain, makes the earlier pause ineligible. This restores the condition by
setting it again through Claude's native command. Claude owns the run's counters.
