# Heartbeat header observation and controls gap

The heart beside the daimon name reads the existing configured owner console's
`heartbeat status` through the authenticated Interaction adapter. It creates no
producer, scheduler, inference, native input, resource grant or provider change.
Status reads reuse visible foreground app refresh, coalesced to at most one per
10seconds; manual Refresh reads once. No new background poller is installed.

Click, context menu, touch long-press500ms, Enter/Space or Shift-F10 open the same
menu. Escape/Close restores focus. Paused, unconfigured, unavailable and error
stay distinct. The heart pulses only when the backend explicitly reports
`operational=true` and admission/configuration/error observations do not contradict
it. An open admission gate or a running execution is insufficient. Operational
evidence expires after15seconds or tab hiding; failed reads clear it. Reduced
motion replaces the pulse with a steady labeled heart.

The menu distinguishes an expired observation window, a stopped/capacity-limited
observer, an expired inference window and exhausted inference allocation. These
known dependency states cannot pulse even if a contradictory positive flag is
present. Unknown dependency states stay unavailable. When supplied by the owner,
the menu shows the last source-check outcome/time and the previous successful
source-check time after a failure. Different or unconfirmed global/lane generations are labeled.
An unfinished source check states that completion was not observed; it does not
claim that an old process is still running. These source timestamps never prove
native action, reply delivery or current operational readiness. Reports and
other lanes leave the preceding Messaging observation available to the existing
readiness check. Its loop, generation and freshness constraints still apply.
A newer Messaging check supersedes it, including when it fails or is still
running.

Selected per-body receiving state belongs in the owning current service record.
An older backend without conditional capabilities leaves control rows disabled
with explanations; a compatible selected backend enables the explicit controls
below. Configuration never activates resources. Messaging is the initial lane;
Issues, Sensory, Tasks and Bitácora remain unsupported/off until separately
qualified. Missing operational proof keeps the pulse unavailable, independently
of whether conditional controls are supported.

Matrix owns the shared generation-aware global/lane control contract and receiving
activation. Once selected, the App can bind those actual commands and observed
states under its existing authenticated actor/CSRF controls. This UI release does
not complete lane enable/pause, Core adoption or actual operational acceptance.
Preserve current work, providers, all other goal states and the original voice
roadmap. Software delivery uses the normal all-receiver route and actual evidence;
source/browser checks alone do not establish served or human-phone acceptance.

## Prepared conditional App integration (not receiving activation)

The App POST on the same heartbeat route requires the existing authenticated
paired actor, same-origin boundary and session CSRF token. Interaction-only
paired devices may use it; monitor-only credentials remain read-only. Payloads
are closed and limited to `set_paused` or `set_lane_paused` for `messaging`.
Generations are nonnegative safe integers; paused is a boolean. The adapter
reads current owner status before sending, requires the advertised
`telecodex.heartbeat-controls/v1` capability and the relevant conditional flag
and action, and refuses unsupported lanes or stale revisions. It uses the
existing owner console, never another scheduler/control service:

- Global: `heartbeat pause GENERATION` or `heartbeat resume GENERATION`.
- Messaging: `heartbeat pause-lane messaging GLOBAL_GENERATION LANE_GENERATION`
  or the corresponding `resume-lane` command.

The receiving native handler must check both revisions atomically before fences
or cancellation; the App preflight is not a replacement for that check. Earlier
readers without the capability leave the UI disabled and receive no write.
A rejected, interrupted or unconfirmed write causes a status read, never an
automatic retry. Only the person's next explicit action can send another command.
A successful lane selection does not resume the global gate, create resources,
change providers or establish operation. Other lanes stay disabled even if the
backend supports additional internal sources. Configuration is not exposed.

This source preparation does not select native/Core code, restart services or
activate heartbeat. Resolve actual served versions and per-body native support
through the owning current service record; source capability is not selection.

### Fresh native operational observation

The owner status emits `operational` and one nonaccumulating
`operational_evidence` observation. This source successor must still be selected
on the receiving bodies; older backends supply no positive proof.

```json
{"operational_evidence":{"schema":"telecodex.heartbeat-operational/v1",
  "generation":4,"observed_at_unix_ms":1794093000000,
  "valid_for_seconds":15,"operational":true,"reason":"ready",
  "lanes":{"messaging":{"generation":2,"operational":true}}}}
```

A positive observation requires the actual existing maintenance task handle to
be live and a successful selected Messaging check performed since that loop
started. The last check must match both exact generations. Source freshness is
bounded by two configured check intervals plus15seconds, allowing the existing
serial bounded recovery pass; stale, interrupted and failed checks remain
unavailable. The existing cadence, check ceiling and expiry do not change.

Both finite windows must be current, sufficient unreserved inference capacity
must remain and observation capacity must be available. An unresolved pending
attention return cannot report idle readiness. The existing writer lease must
still be held by this live loop. Through the existing
native connection, the owner reads the serving Core's explicit
`initialize.boundedIdleTurn` support advertisement and `thread/read` for the
selected existing thread. It verifies identity, actual model/provider/effort,
idle status and direct-input readiness. It sends no resume, turn, malformed
mutation probe, provider request or reservation. Missing support on an older
Core stays unavailable. A busy native conversation is explicitly waiting.
These checks establish current readiness, not a promise of provider success or
future delivery. Genuine useful work and its receipts remain separate evidence.

After the bounded native read, the owner rereads its generations, windows,
resources and entry binding. Changed controls/bindings refuse positive evidence.
The frontend requires the matching evidence document and both generation values,
rejects future or older-than15second observations, and expires its pulse at the
earlier native observation deadline or either finite window. Re-reading an old
proof cannot extend its lifetime. Tab hiding and failed reads clear the pulse.
Only fixed reason classifications are exposed; arbitrary private native/adapter
errors are not copied into status.

The producer separately retains one replaceable `last_check` with sequence,
generations, start/completion milliseconds and outcome, plus the last successful
check time. A failed read uses `matrix_inbox_unavailable`; an interrupted check
may remain `in_progress`, which never claims that an old process is still alive.
The producer metadata cap includes this record (256KiB finite,4MiB continuous). These source timestamps
alone still do not prove operational readiness, native action or reply delivery.

## Versioned native control successor

### Explicit owner renewal of an expired window

Observation and execution have independent finite policies. Initial
`configure-producer` selects its own 30–3600 second cadence, 1–1024 lifetime
checks and deadline within seven days, even when the execution account is absent,
expired, exhausted or unavailable. Global/lane pause and source-binding fences
still apply. Successful authenticated inbox pages and source-check observations
are retained under the existing caps; unavailable execution resources prevent
offer-cursor advancement and native-return reservation. Later authorized
execution sees the same original sources, without replaying them as new messages.

A Stop advances the human's admission epoch and retires the producer's binding
while it fences the entry. Once that Stop is released or resumed, the next check
adopts the current epoch when the same session, native thread and entry binding
still own the entry, no maintenance writer holds it, no execution is owned or
stopping and no return is reserved, submitting, uncertain, or accepted without a
recorded review. Otherwise
the producer stays `binding_retired` until an owner reconfigures it. Status shows
the last adoption as `producer.rearmed_after_stop` (previous and adopted epoch,
time). Re-arming keeps global and lane pauses and never resubmits earlier work.
Neither configuration nor an empty check spends inference attempts.

The purposes this parent had already selected follow the re-arm: the producer's
operating purpose, the finite review's purpose and each periodic task's purpose.
Their human originals were admitted in the epoch the producer left, so the re-arm
records that exact epoch in `producer.carried_epochs` (count shown in status,
bounded to the latest 16). Revalidating an already selected purpose accepts an
original from a carried epoch only while the producer is armed in the current
epoch; the original must still be the same retained, unchanged input of the same
session, native thread and binding, with no Stop fence or writer hold, and its
revision must equal the pinned one. A newer or unrelated original never replaces
a purpose, and a new selection (configure, review, task select or replace) still
requires an original from the current epoch. A Stop not yet released, a newer
Stop not yet re-armed, or a changed session or native thread keeps every purpose
`purpose_retired`. A parent re-armed before this record existed carries the
`from_epoch` of its last `rearmed_after_stop`.

A check that returns without observing because the binding or a purpose is
retired is never silent: it logs a warning once per new reason and status keeps
`producer.inactive` (reason, error, since) while that state lasts. Status also
shows `producer.purpose_error`, `finite_review.purpose_error` and each periodic
task's `purpose_error` whenever the purpose cannot be accepted.

The owner status also retains `producer.matrix_inbox_recovery`, the most recent
failed Matrix inbox check and the first subsequent successful authenticated read.
It survives later successful checks, other lanes, and restarts of the same
producer. It retains the original activation and times for both observations.
A later failure replaces this pair. New failures also retain the bounded
`matrix_inbox_failure` stage for local owner selection, adapter startup,
deadline, unconfirmed adapter outcome, malformed adapter response, or a page
that could not be retained. Older failed observations may omit it. The stage
does not identify a network root cause or include adapter exception text.
The first successful read is source recovery evidence. Recipient delivery and
model execution have separate receipts. This evidence uses the existing check.

The owner can independently renew an expired observation deadline:

```
heartbeat renew-observation GENERATION PREVIOUS_EXPIRY_MS NEW_EXPIRY_MS [MAX_CHECKS]
```

This requires the exact paused global generation and a new deadline within seven
days. It preserves the check ceiling/count, cadence, original sources, pending
returns (including uncertainty), cursors, resource contract and reservations.
Without `MAX_CHECKS`, exhausted observation capacity refuses renewal. An explicit
owner-selected successor may supply a nondecreasing **absolute lifetime ceiling**,
leaving 1–1024 remaining checks after the existing count. For example, count120
and ceiling240 permit another120 checks; the count remains120. Unused predecessor
capacity is included in that remaining total, never added again. The predecessor
must be expired or check-exhausted; this can succeed a check-exhausted window before
its deadline without clearing source/receipt capacity failures. This is an explicit
finite model-free operating-policy grant, not inferred permission or an account
refill. Its receipt retains the old/new ceiling. One replaceable receipt makes an
exact lost-ACK repeat idempotent at the same paused generation. A separate Resume
is required. This command is owner-console only and absent from model actions.
It grants no execution permission, retries or automatic future renewal.

The owner console additionally supports:

```
heartbeat renew-window GENERATION PREVIOUS_EXPIRY_MS NEW_EXPIRY_MS
```

Use only under an explicit owner-selected new operating window. Read status,
pause at its exact generation, and supply the observed common resource/producer
expiry. The predecessor must be expired and the new window must end within seven
days. Matching producer/resource deadlines change in one transaction. An already
longer independently authorized observation deadline stays unchanged; otherwise
select a sufficient observation window before renewing execution. The account ID, lifetime reserved
attempts, request/execution limits, producer check ceiling/count, cadence, source
bindings, cursors and pending identities remain unchanged. Exhausted capacity,
changed bindings and unresolved/uncertain native work refuse the operation.

An exhausted pending return proven never submitted can receive one additional
admission of that same original. Its lifetime attempt count advances; the existing
resource account charges any new native execution normally. The current renewal
receipt identifies that source and exact next attempt. It cannot grant another
automatic retry, refill an account or revive accepted/uncertain work.

Renewal leaves global/lane pause states unchanged. Explicit resume is separate;
it reconciles only proven-unsent pending generations. The model-accessible
`heartbeat_control` actions cannot renew windows. The `window_renewal` status
field retains one replaceable current receipt; inspect it after an uncertain
console result instead of inventing another command. Exact repeats at the same
paused generation observe the retained operation without another renewal.

This source support is not receiving selection or authorization to extend a
particular expired operating contract. Operational evidence and the useful
message/action/reply/narration/pause journey remain separate requirements.

The source successor adds `controls.schema=telecodex.heartbeat-controls/v1` with
`conditional_global=true`, `conditional_lane=true` and explicit `actions` in
status. These describe supported writes, not operational proof or receiving
selection. The old selected reader may omit them. A UI must not infer support
from a release label, `admission_paused=false` or a configured producer.

The same scoped `heartbeat_control` handler accepts:

```json
{"action":"set_paused","paused":true,"generation":7}
{"action":"set_lane_paused","lane":"messaging","paused":false,"generation":2,"global_generation":7}
```

Both global and lane revisions are checked atomically before any write or
owned-execution cancellation. A stale page must refresh; it must not silently
retry its intent with a newer revision. Unsupported lanes cannot be activated.
Resources/cursors are conserved and no account or producer is created by these
commands. Bare owner `pause` remains the unconditional emergency control.

Owner console equivalents are `heartbeat pause GLOBAL_GENERATION`, and
`heartbeat pause-lane LANE GLOBAL_GENERATION LANE_GENERATION` or
`heartbeat resume-lane LANE GLOBAL_GENERATION LANE_GENERATION`.
Existing explicit owner commands remain compatible. The source change does not
add a web write endpoint, operational evidence, Core adoption or activation;
those remain actual receiving integration work.

## Source health does not request inference

An inbox read failure or recovery updates the bounded source observation and
last-check/last-success status only. It does not create a heartbeat offer,
reserve an execution or wake a model. A genuine unreviewed source can still
create an offer after recovery. Existing health-only returns and seen cursors
remain historical evidence; changing this policy never refunds reservations,
rewrites an original or resets the resource account.

Receiving evidence found one useful Eko message execution and three separately
accepted, reviewed health-only batches. Each reserved its12-attempt allowance,
exhausting the original48-attempt peer contract. Those are reserved maxima,
not measured tokens or money. The implementation removes those automatic
health-only batches rather than replenishing their account or moving the same
work into another inference loop.


## Continuous owner-selected messaging

An explicit ongoing-operation request may replace the pilot's lifetime with
`heartbeat continuous GENERATION ATTEMPTS_PER_HOUR` on the existing owner console.
Pause first and use the exact current global generation; resume explicitly afterward.
This command is not a model tool, does not enable another lane, and refuses an
unresolved native execution, changed generation or replacement rate. Exact repeats
retain the selected hourly window and every reservation. No far-future timestamp,
new contract UUID, daily counter reset or automatic renewal job is involved.

The original pilot contract and historical reservations are preserved. Remaining
pilot capacity is consumed first and never refilled; finite review purposes can
still constrain their admission to that remaining original balance. A recurring
ledger separately counts every new complete execution against its
hourly allowance before provider I/O, retaining cumulative reservations across
hour boundaries and restarts. Clock rollback cannot reset the current hour. Each
execution keeps its existing attempt, complete-request byte and time limits. An
exhausted hour reports `rate_limited`; bounded model-free checks continue, originals
remain pending, and useful attention becomes eligible when the next hour has capacity.
Continuous operation is not unlimited inference. Pause/conditional lane controls
and the existing owner/service stop paths remain available.

The existing producer retains its cumulative check count and source frontiers,
without the pilot's absolute expiry or cumulative check ceiling. Idle checks and
health failure/recovery never start a model. Operational evidence still requires
the actual live loop, current owner, eligible native entry/profile, capacity and
fresh exact-generation source check; its proof expires after15seconds. A continuous
mode label or open gate alone cannot pulse the heart.

Continuous cache retention keeps at most eight completed and reviewed heartbeat batches,
eight resolved incoming-original projections (`recipient_copy_proved` or explicit
`no_reply`), and64 own-body echoes. Unreported/native-unresolved batches and
pending, deferred, merely submitted or uncertain replies are preserved. Retirement
never changes accounting or the persisted native inbox frontier. Old pages cannot
reintroduce a retired projection. Canonical signed Matrix originals/authoring/
delivery receipts and native conversation turns remain in their owning journals;
this is bounded projection retirement, not history deletion or task completion.
Continuous operation has128 retained-return slots and a4MiB producer document,
separate from the unchanged48 execution envelopes/hour,64 possible provider
attempts/execution and600second execution deadline. This accommodates more than
two full hours of exceptional retained outcomes; ordinary reviewed work rotates
indefinitely with at most eight reviewed details. Finite contracts keep their
original16-return/256KiB bounds. Metadata headroom is not spending authority.
The reviewed cache is reduced further if protected outcomes approach capacity.
Exact reported revision plus an observed terminal execution is required to retire
reviewed detail. Terminal proof is retained on the same return before its separate
execution cache can age out. Unknown, unreviewed and uncertain outcomes stay
intact; they are not replayed or falsely marked reviewed to create headroom.

The continuous128batch/256cursor/4MiB limits still refuse genuinely unresolved
backlog, rather than discard it. If every slot is protected, the owning unresolved
work must be reconciled; the producer does not silently drop it. Older finite
policies retain their prior behavior.

Use `matrix_response` action `no_reply` with the exact original/revision and a
bounded reason only when neither a response nor further work is needed. It sends
nothing, creates no response intent, and cannot replace a submitted/uncertain
intent. Keep real pending work explicitly deferred. `heartbeat_reported` remains
review acknowledgment and must not be used as proof that peer work is completed.
Rollback to a finite-only reader stops continuous attention; do not restore an old
journal or pretend that its expired pilot became a current allowance.

A failed or interrupted accepted attention may end before it can report review.
On the next model-free check, an exact heartbeat-owned terminal physical receipt
settles that admission as `attention_failed` or `attention_interrupted`. Its return,
originals and response uncertainty stay retained; no review, reply or completion
is invented. The attempted source revisions are fenced against automatic replay,
without refunding reservations. New genuine originals can still be admitted.
Unmatched, running and uncertain executions remain pending. A transferred
execution settles only after an exact terminal receipt for its original physical
turn; human successor turns and cancellation ownership stay unchanged.
Status retains `last_attention_failure` separately from present
operational readiness. This does not authorize a failed task retry.


## Native account-owner client preparation

The trusted native event callback may opt into `FundedInferenceAllowance` with
an already authorized journal cycle. The existing bounded start then sends
`providerReservationCycleId` to Core17; an older reader rejects it and there is
no ordinary-start fallback. Attempt-only `InferenceAllowance` keeps its existing
wire shape and does not become a monetary grant.

`turn/providerAttempt/reserve` is handled before ordinary turn-event filtering:
it may arrive before the start ACK and has no turnId. Match the selected thread,
canonical cycle/attempt UUIDs, original complete-request ceiling, attempt count
and absolute deadline before calling the host accounting owner. Only its explicit
`ProviderAttemptReserved(true)` authorizes the exact response. Duplicate attempts
or ordinals cannot call the owner again; a refusal/error fences subsequent
requests in that cycle. Cancellation and the original deadline remain effective
while the owner is pending. A late result cannot renew the horizon or create a
new attempt. No model tool, human question or account choice comes from the RPC.

The host command has an opt-in `--native-owner --funding-binding FILE` session
mode. Its protected operator file selects the existing journal, approval and
accounting public verifiers, instruction/task and verified cost registration.
The startup line selects only the observed body/thread/model/provider, retained
local execution ID, original sequence/ID/native content hash, channel and retained
parent allowance; it cannot select an account or trust root. The authenticated
SDK content hash must match the App-retained native hash before reservation;
this is distinct from the journal digest of the complete signed document.
The current authenticated SDK reads that exact original. A signed registration
with `source_mode="app_owned_inbox"`, `source_channel` and the exact
`instruction_sha256` uses the App-owned source directly. It stores only source
references and a distinct signed-document digest in the existing native-owner
marker. There is no second queue or requirement for peers to include financial
metadata. The default legacy `coordination` mode still requires its eligible
funded coordination work row; neither mode falls back to the other. A selected
signed task must express the authorized Messaging purpose; selecting a cost
policy never expands the task or its social effect permissions.

`CycleContext.prepare` reserves that signed work before dispatch; the host builds
the native owner outside a journal transaction. No pinned ephemeral reviewer or
private-reply broker is needed for accounting. This account-only context has no
communication broker: native effects still use the App's existing authorized
routes, not an invented effect permission.

One child keeps the capability for the whole turn. The existing receiving SDK
bootstrap forwards this mode and its private binding. Startup uses the existing
host command deadline; sequential frames inherit the original parent deadline.
Input is bounded to64KiB and responses fit one atomic nonblocking pipe write.
Frames reserve one exact attempt, record its unsigned usage observation, bind
one observed native turn, submit a signed usage receipt, or reconcile that same
turn only after the trusted host observes
all admitted effects. EOF, expiry, invalid frames or lost writes retain ambiguity;
there is no restart/reconstruction, replay or refund. A closed pipe is not a
terminal native receipt. Signed accounting and terminal reconciliation are
separate; missing usage retains maximum exposure even after a known terminal.
The signed owner descriptor also supplies positive `maxOutputTokens` from its
instruction. App forwards it as `providerMaxOutputTokens` on the same bounded
start; it is not a model option or an account choice. The native HTTP/WS physical
request must contain that ceiling (or a tighter explicit cap), including retries
and inherited Responses compaction. Unknown old readers reject the requested
contract rather than silently execute without it. The unselected ordinary
attempt-only path remains unchanged. The provider must still be independently
qualified to honor the field and the complete exposure/route/isolation contract.

Funded starts explicitly request `providerUsageObservations`. The owner-only
`turn/providerAttempt/usage` callback accepts only an attempt UUID/ordinal already
authorized in this cycle, with a32KiB closed payload. Identical duplicates reuse
the retained acknowledgment; conflicting or unreserved reports are refused.
Reporting uses the original deadline and bypasses new-work admission checks so
an admitted response can be accounted for after a pause. The child stores the
observation on its existing provider operation, not another queue or charge.
The pipe admits at most `3 * maxProviderAttempts + 2` frames, including reserve,
observation and signed settlement per attempt plus bind/terminal. Invalid or
uncertain acknowledgments fence the child; no automatic write replay occurs.
Unsigned tokens or provider metadata never change actual spending.

The protected `telecodex.native-funding-binding/v2` selects `usage_receipt` with
an absolute command argv and `timeout_seconds` (1–60). The v1 binding remains
observation-only. The one-shot accounting command receives only the bounded
exact-attempt receipt request on stdin and returns JSON `null` or `{usage, proof}`
on stdout, at most64KiB. It inherits the owned host process group and must not
daemonize. It starts with an empty environment, so the selected command must
resolve its own custody without inheriting listener credentials. No shell is
used, stderr is discarded, and its timeout cannot exceed the original cycle
deadline. Failure, excessive output or missing signatures
retains the existing maximum reservation. The child persists the observation
before requesting a receipt once; duplicates and lost acknowledgments never
rerun the command. Reconciliation of an independently recovered valid receipt
uses the existing settlement API. The existing public trust selection verifies
the signature; this adapter supplies no signing key, prices or default account.
A real qualified accounting authority/route remains unselected.


A trusted `not_started` reconciliation requires the actual native
`NativeInputNotSubmitted` result, no physical binding and an atomic journal check
that the sole operation is the returned native-owner marker. Even a pre-ACK
provider intent prevents this conclusion. Successful exact acknowledgment permits
normal bounded App metadata retirement; uncertainty retains the linkage. This
never refunds attempts, resets cycle counters or recreates the original.

An external input cannot inherit a financial cycle. Before writing it, the
owning App transaction marks only that automatic execution as stopping and the
native callback returns typed `FreshExecutionRequired`. The human input retains
its original and uses the existing ordinary queue. Conditional controls receive
`known_unsent` plus their existing settlement callback, including cancellation
and queued-exit paths; there is no independent-writer fallback. Internal workflow
returns retain their existing bounded `retained_unsent` recovery only for this
specific local refusal. Already-submitted inputs remain uncertain.

The Unix native event loop now has an opt-in `matrix_transport.native_funding_binding`
caller. One owned child supplies startup, exact-attempt reservations and physical
turn binding. Current App ownership and immutable source are checked before and
after reservation; later pause or ownership transfer prevents a positive reply.
Cancelled pipe exchanges fence that child permanently. An unconfirmed or
cancelled physical-turn bind cancels the same native turn through the existing
interrupt loop, without waiting for the child timeout or claiming it stopped.
Missing configuration
retains ordinary attempt-only fuel; a selected financial error never falls back.
Other lanes are not selected by this Messaging configuration.

This remains an unselected source candidate. Ordinary signed group/directed
originals are covered by the App-owned source mode; human handover and known-no-start source paths have local qualification.
Actual composed receiving adoption remains unperformed. The Rust terminal callback closes its child conservatively; it does
not manufacture signed usage or financial reconciliation. Physical-attempt usage
now reaches the existing owner journal in the source candidate; authenticated
settlement and actual route/exposure/isolation qualification remain unfinished. No private funding file is provisioned by these
changes and the unconfigured handler still denies financial reservations.

An opt-in composed receiving test uses a built real Core app-server, the real
App shared-WebSocket client and its owned Python child, and the existing signed
Matrix group/account fixtures. Run from this App checkout with the matching
Matrix source/dependency environment selected explicitly:

```sh
PYTHONPATH="$MATRIX_ROOT/src:$MATRIX_ROOT" \
TELECODEX_TEST_CORE_BIN="$CORE_ROOT/codex-rs/target/debug/codex-app-server" \
TELECODEX_TEST_PYTHON="$MATRIX_TEST_PYTHON" \
cargo test --locked --bin telecodex actual_core_usage_reaches -- --ignored --nocapture
```

It owns one temporary Core home, loopback endpoints, signed synthetic original,
accounts and accounting key, with a30-second run bound. Provider retries are off;
no installed runtime or real account is opened. The observed path reserves one
physical attempt, carries its exact three-token completion through App into the
journal, verifies a synthetic eight-unit signed settlement and reconciles the
same physical turn. It asserts one call and zero remaining exposure. Temporary
state and owned processes are removed at test end. This proves composed code
routing; it does not qualify real prices/credentials, installed receiver adoption
or useful peer work. The test stays ignored by default because the exact Core
binary and Matrix environment must be selected, not inferred from a live body.

The companion `actual_core_process_owner_dispatches_tool_and_retains_signed_usage`
case uses the same fixture and a Core package supporting `processLimits`, with
its `codex-exec-server` sibling. For local qualification, build both from
`codex-rs` with `cargo build -p codex-app-server -p codex-exec-server-cli --bins`
to reuse one dependency-feature build. Select the test with the same environment and
`cargo test --locked --bin telecodex actual_core_process_owner_dispatches -- --ignored --nocapture`.
It selects the existing named explicit-root permission profile and requests an
actual `exec_command` through Core's registry and handler. The check requires
workspace AGENTS context, a writable private actor HOME, a separate denied executor
CODEX_HOME, no ambient environment marker, denied synthetic private/native files,
and denial of the same executable through both `/usr/bin` and `/bin`. It writes
one exclusive result artifact and requires useful output in the next provider
request. The receiving launcher must support bubblewrap `--argv0`; qualify that
prerequisite with the exact package before selection, rather than putting trusted
helpers in actor-writable directories. Its two synthetic provider completions must
produce two signed usage observations, sixteen synthetic settled units and zero
remaining exposure in the same Matrix cycle. This is an opt-in qualification
case, not installed receiving evidence or real monetary accounting.

The default App owner explicitly refuses financial reservations. This source
prepares the native client, not a configured account or receiving activation.
The provisioned consumer must use the existing Matrix `CycleContext`/schema5
journal and verified cost contract, retaining exact attempts and conservative
exposure across restart or lost responses. Local duplicate tracking is not that
durable ledger, and writing an authorization is not proof of provider usage.
Real account/route/exposure qualification, authenticated per-attempt usage and
credential/tool-route isolation remain necessary before monetary enforcement.


## Attributed Matrix messages in Conversation

The existing owner presentation accepts optional `inbox` and `responses` cursors
beside `delivery`, `native` and `matrix`. Native console form:
`presentation list|before DELIVERY NATIVE MATRIX INBOX RESPONSES`. Each source
has a stable ID and exact revision; pages contain at most eight sources per
cursor with `more`/oldest/newest continuation. Rendering reads the authenticated
owner/current-entry store only, with no Matrix transport I/O or new journal.
The existing bounded projection retention still applies; this is not a complete
archive of the SDK's canonical signed history.

A successful Messaging check can inspect one existing response intent after its
authoring deadline through the owner-selected Matrix adapter. The check uses
the configured transport deadline and the existing authenticated outcome writer.
It never submits a response, creates a return or takes an inference reservation.
Unconfirmed intents are eligible again after ten minutes, then an hour,
then at most once a day while their original record is retained. The last
attempt and backoff survive restart. Missing or invalid receipts leave the
current delivery state intact. A later positive receipt updates the same
outgoing item, and the existing owner inspection remains available.

Incoming `matrix-inbox:UUID` sources keep their original canonical revisions.
Their direction and sender label are presentation metadata, not revised offers.
Own `matrix-response:ORIGINAL_UUID` sources expose exact retained response text,
source author, original parent/thread/send IDs, and the actual retained native
outcome. A monotonic projection sequence in the existing handling record makes
later delivery/uncertainty changes discoverable even for older originals. Legacy
handling records remain readable before their next update. Updating that record
never changes or reoffers the incoming original. Submitted/uncertain intent is
not recipient delivery; a signed receiving copy is not comprehension, task
completion or human hearing. No-reply dispositions author no outgoing speech.

Conversation labels peer speech explicitly and exposes source/receipt details.
An outgoing item is partly delivered when a current receipt confirms some
recipients and the complete delivery has not been proved. A sender's own copy
does not count towards recipient delivery.
The same signed event shown through ordinary results, own response receipts or
inbox copies is represented once when those views meet. These raw message cards
do not automatically speak as the local daimon or trigger avatar reply animation.
Their Reply button retains a context-only source reference for discussion with
the paired human; it creates no peer destination, send, approval or replay.

Model-free source checks continue at the existing cadence while the entry is
busy, retaining attributed originals for Conversation without reserving inference,
advancing selected-offer cursors or marking them reviewed. Actual native attention
still requires a free entry; bounded heartbeat delivery refuses to steer an active
ordinary execution. This fixes source visibility starvation separately from the
remaining fair execution admission limitation. Native active goals may continue again at the same
terminal checkpoint, leaving no usable polling interval. Open continuous controls
therefore do not establish intake or fair admission under an always-active goal.
The existing native user-input queue does not carry the bounded application
context/allowance contract. Do not forge a user message, pause the goal, globally
withhold goals through maintenance, or borrow an active execution's unlimited
budget to make a readiness indicator positive. Fair per-entry checkpoint
admission remains part of the existing heartbeat/progress-review implementation.

## Finite selected progress review within standing messaging

The owner console's `heartbeat select-review GENERATION CONTRACT_JSON` selects
one initial report-review successor on the existing bound parent. It requires
an exact paused global generation, a paused Reports lane, no unresolved execution
or pending return, no prior review selection and no existing Reports sources.
For an existing production review, the same command updates only the selected
report files/pointers after pending returns have been reviewed. Purpose, cadence,
production funding and expiry/check policy must match the existing contract.
Checks, next-check time, resource reservations, source cursors and historical
returns are preserved. A finite pilot cannot be renewed through this operation.
Use this path when an owning project adds a current milestone/blocker field;
do not leave permanent review watching only obsolete initialization fields.
It changes no source frontier, seen revision, original check counter, native
binding, global/lane generation, goal, resource contract or historical reservation.
It does not resume either control. After selection, use the existing explicit
lane/global resume controls; pause the Reports lane to stop this review while
preserving Messaging.

The contract contains the actual retained `purpose` (`input_ref` and `channel`),
`reports` (the existing exact owner-file/JSON-pointer contract, at most sixteen
sources, each keeping its own stable `report:ID` cursor when others are added),
`interval_seconds` (900 through3600), `max_checks` (1 through96) and
`expires_at_unix_ms` (future and within24hours). Select milestone/blocker fields,
excluding a report's changing clock. This is deterministic source observation;
it does not certify that semantic review, child admission or delivery occurred.
A changed eligible batch carries this review's own exact human-purpose reader,
separately from standing Messaging's original. Empty checks reserve no inference.
One pending/uncertain return prevents another review. The existing native entry
worker remains the sole execution owner; there is no additional scheduler.

Review executions reserve only the original shared pilot balance, at most four
executions in total, without borrowing the recurring Messaging allowance. Other
Messaging work can consume that balance first. With the selected12-attempt
execution bound and48remaining, at most four executions remain shared; they are
not earmarked reviews. Reservations are charged before native/provider work,
never refunded after failure, uncertainty, restart, pause or expiry. The same
hourly bound also applies while continuous operation is selected. Exhaustion or
expiry stops new review admission and preserves standing Messaging. A review's
native deadline is capped by both the existing execution bound and review expiry.
There is no renewal/reset/replacement command for this selected review purpose.

Selecting review installs a resource-record compatibility marker before exposing
its sources. Strict older resource readers refuse that selected account instead
of interpreting Reports as standing-funded work. Keep a compatible reader when
rolling back software; preserve the current journal/account and later originals.
An unselected successor leaves the previous account representation unchanged.
Receiving selection and a useful native review must be verified separately from
source tests and metadata observation.

Finite Reports checks snapshot their selected fields even while ordinary native
work is busy. A changed relevant source retains one known-unsent metadata return
without an execution reservation or native/provider call. Existing bounded
known-unsent retry accounting is preserved. Idle recovery
checks current source/purpose/expiry and capacity, then makes the first actual
admission attempt. No second scheduler, fake human queue or busy-turn steering
is introduced. An unavailable report is a failed source observation with explicit
`selected_report_unavailable`, rather than a successful empty check.

A proved completed physical attention turn without `heartbeat_reported` retains
`accepted_terminal_unreviewed`, not a semantic review/task/delivery claim. Its
exact attempted source revisions are fenced from automatic replay, while new
originals may proceed. The same rule applies to transferred ownership only when
that original physical turn has an exact terminal receipt. It does not cancel,
resume or settle a later human successor. Status exposes
`last_completed_without_review`. Existing
reported-review semantics and bounded retention are unchanged. Unknown, running
or mismatched physical outcomes never authorize this settlement. This corrects
an observed Oliva deadlock at completed local581; do not forge its review mark.

### Production defaults and selected progress review

The owner-only `heartbeat production-defaults GENERATION SOURCE_JSON_STRING`
selects normal operating capacity after an exact global pause. Retain the actual
owner direction as operator provenance, never new speech from the receiving paired
human. Selection does not resume a control, reset an hour, refund history, change
an account or extend an already admitted native execution.

Production uses64 provider attempts and600seconds per new execution, keeping the
configured request-byte limit. Its recurring bound funds48 full new execution
envelopes/hour: at most3072 reserved possible provider attempts, shared by selected
work. Empty, unchanged and health observations use no inference. Reservations
are conservative upper bounds, not actual model calls, token use or money. The
service has no trial lifetime; existing pause controls remain available.

The immutable pilot contract, previous native allowances, lifetime/hour counters,
source frontiers and uncertain originals remain unchanged. Production's separate
`effective_execution` is the active envelope; the pilot's12/300 fields are not its
current limit. Historic smaller reservations stay charged in original attempt
units. Strict account readers require the compatible production reader on rollback.
Actual receiving failures exhausted12 attempts and the300s deadline; these are
observed reasons for selecting the supported production envelope.

A newly selected review specifies `production:true`, `max_checks:null` and
`expires_at_unix_ms:null`. It keeps its exact retained human purpose and owned
JSON-pointer sources, runs through the same parent at15minutes or slower, and
shares production funding. Unchanged projections stay model-free. Retiring the
purpose or pausing Reports/global stops admission. Legacy finite reviews retain
original pilot funding, per-execution limits, expiry and four-execution ceiling.
No other lane, scheduler or silent finite-review conversion is selected.

Canonical checks continue while busy. New attention and known-unsent recovery
observe native contention before spending an attempt; a free local slot alone is
not proof that native is idle. A known busy native defers admission without a
reservation. An unloaded cache retains the existing model-free resume path;
missing metadata is not a new permanent activation gate. Mandatory atomic native
admission still verifies readiness/profile and handles later races.

When that read observes `notLoaded` and a null direct-input capability, status
reports `native_idle_unloaded`, presented as ordinary waiting. A cold native cache
is not an explicit admission refusal. It does not pulse as ready, resume a thread
or spend an attempt merely for the indicator. Explicit false admission capability
still reports unavailable; the ordinary work path and atomic admission are unchanged.
For a raw diagnostic read, reuse the shared proxy's WebSocket transport, as the
runner does. Sending newline JSON directly to that proxy never initializes it
and is not evidence of a native outage. Ordinary status uses the existing CLI.

At an acknowledged physical goal terminal, eligible pending canonical attention
can release the completed ordinary collector. The existing parent then admits
attention through the normal native idle check. Without eligible pending work,
collection stays across the configured idle checkpoint. Exact terminal metadata
can reconcile a missed terminal without importing or retiring missing output.
No goal pause/edit, native interrupt or input replay is needed for this handoff.

Production selection retains one bounded recovery permission for an already
exhausted original proved never submitted. Its exact return ID/next attempt stay
in one account-sized receipt. Repeating selection grants no further attempt.
Admitted, uncertain and completed executions are excluded. Explicit resume still
reconciles only proved-unsent generations; no fictitious trial renewal is used.

During listener delivery, inspect actual owned execution before pausing admission.
Let admitted work finish; preserve its original allowance and terminal outcome.
Use the current conditional heartbeat controls around the selected handoff and
restore only that operation's unchanged pause. A queued attachment is not actual
collection. Its final proof must postdate the replacement listener's process start,
not the earlier whole-operation preparation timestamp.

Fresh canonical Matrix originals retained during busy work expose
`producer.unoffered_inbox` before any return or reservation exists. They can
release a finished ordinary collector when Messaging is enabled. Already
attempted source revisions and a paused Messaging lane cannot trigger that
handoff. Status reads only local retained metadata and perform no live inbox I/O.

## First activation and recovery after a native profile refusal

Provision the App and its native Codex package as a compatible release set.
A running upstream daemon does not establish support for
`turn/startBoundedIfIdle`; an actual unsupported-method reply is a package
compatibility defect, not missing human authorization. Reuse the qualified
complete native package and the existing scoped daemon update route. Do not
reenroll the being, collect fresh membership signatures or substitute accounts.

Initial producer/resource configuration now persists its existing paused
control at generation zero. Selecting continuous operation therefore needs no
redundant pause solely to materialize a database row. Activation still requires
explicit global/lane resume with current generations.

After fixing a native refusal, ordinary explicit resume also reconciles a
rejected heartbeat return when its exact source and native-thread execution
receipt proves terminal `not_submitted` with no physical turn. Recovery keeps
the original source identity, attempts, resource reservations and history; the
existing worker makes the next bounded admission attempt. A mismatched,
physically admitted or uncertain execution remains ineligible. Do not edit the
live database or manufacture a new message to get past a pending batch.

The same explicit pause and resume settle a return that is only labeled
`uncertain` when its own execution receipt proves terminal `not_submitted`
with no physical turn, and its local turn holds no native receipt: no native
session or execution body (or the proof of its worker that it wrote nothing), not
running, and no general delivery sending, delivered or uncertain. It becomes `retained_unsent` with the same source and
attempts, and the existing worker makes the next bounded attempt. A known
unsent attempt also keeps that receipt when a later generic worker settlement
reports `uncertain` for the same attempt.

An original whose automatic attempts are exhausted is never admitted again.
When it is proved unsent, explicit global resume or a resume of the batch's own
lane retires it as `retired_unsent`, unless an owner window/production retry is
selected for it; resuming another lane never does. Proof is the unlinked return
itself or, once linked to a local turn, an execution receipt for the same source
and native thread with phase `terminal`, an explicit null physical turn and
`not_submitted`, and no review. For a Claude turn that also asks that it named no
native session, or that its worker proved that it wrote nothing, and that no general
delivery of it is sending, delivered or uncertain. The same proof, and no weaker one,
decides whether a batch is tried again. Its originals were never accepted, so the
attempted-source cursor did not advance; retiring also releases them to the busy
bound and the stall detector, and the next check offers them once in a fresh
batch, together with any later mail. An admitted, `attention_failed` or genuinely
uncertain return is never retired or re-offered. A return only labeled
`uncertain` qualifies only after the stricter reconciliation above has made it
`retained_unsent`.

**A batch holds only its own lane, and only for a bounded time, which ends in an
outcome or in an incident of that lane.** Another lane's checks and offers never
wait for it.

- *Out of attempts, proved never sent.* The Gateway does the same as a resume by
  itself, for either engine: ten minutes after the batch was made
  (`LANE_CHECK_STALE_MS`) its lane recovery retires it, once, and a later check offers
  its originals again. The first time that is at once; while the next batches fail too,
  the lane's next offer waits, up to an hour from the one before
  (`next_offer_at_unix_ms`). `lane_health.LANE.unsent_retired` keeps the record: the
  batch, its attempts, how many in a row and since when. The lane's incident counts
  from the first of them, so batches that never get through are still told after
  thirty minutes. One labeled `uncertain`, whatever its receipt, waits for an explicit
  order (below). Production 2026-12-22: three console starts failed at midnight and that one
  Reports batch held both lanes for four days, until an explicit `resume-lane reports`.
- *Any other batch with no outcome.* After thirty minutes it is an incident
  (`retained_batch_undispatched` if it was not sent, `batch_without_outcome`
  otherwise). The time in which a turn of the conversation ran does not count. One
  journaled for the new core has an hour, since its turns are not seen from here. Nor
  does the time in which the person had everything paused (`/stop all`), which holds it
  there; the same for mail that waits behind it.

The record of a stall stays open until it really ends: a batch of the lane gets
through, or a check of the lane that could offer finds nothing left. A check that
could not offer (busy conversation, no resources, the wait above) does not end it. A
retired batch gives its place back when a finite heartbeat needs it.

A batch found in the flag journal without its mark (a crash between the two) is the
new core's, also once this engine has the conversation back: neither retried nor
offered again here. What the new core recorded of it settles it. If this engine takes
the journal item back, the item becomes a retained return of its own, given to the
conversation once, and the batch ends there as unreviewed.

No batch is held for good. Once its bound has passed, `resume-lane` of its own lane, and
never a plain `resume`, ends a batch of which nobody knows the outcome: journaled for the
new core, `uncertain`, or any other with no proof that it was not sent. It ends as
unreviewed and its originals are not offered again, since only an explicit order may
accept that doubt. The execution kept for it no longer holds the checks. This works also
with the producer retired by a Stop, which such a batch otherwise keeps retired. A batch
left `reserved` by a hand-off that failed ends with the same order; proven unsent, its
originals are offered again.

**The conversation itself is apart from the lanes.** All lanes share one native session.
While an execution of it is unresolved, or a delivery to a Claude-served general is
`uncertain`, it would refuse any batch: none is offered nor tried, and none loses an
attempt. That holds no lane, and `resume-lane` ends the execution with its batch. It does
not settle the delivery: only the owner does, with what was observed of it (`general
settle-uncertain DELIVERY_ID EVIDENCE`), whichever comes first. The answer of a resume
names such a delivery (`resume.unsettled_delivery`). After thirty minutes it is an
incident of each lane that nothing else explains (`general_delivery_uncertain`), and any
incident opened while there is one gives both orders. The next check goes on from where each batch
was.

A delivery holds the conversation only while it may still be the end of its native
session. Once a later turn of that session, in the same generation of the conversation,
has completed, the session went on past it: it holds nothing, is no incident and asks for
no order. It stays `uncertain`, since nobody knows what became of it.

All of this is of the old engine's native session, so it applies only while the old engine
owns the conversation. In one that the new core owns, an execution or a delivery that the
old engine left unresolved stops no check and no offer, opens no incident and is not named
by a resume; if the conversation comes back to the old engine, it does again. The owner is
asked of the engine flag each time. A batch that was open before the move is of its lane
and keeps the rules above: past its bound, `resume-lane` ends it.

A batch that a restart cut after its delivery had been recorded as not sent is proven
unsent by that record. The first check after the restart writes it so, and it is tried
again. A batch labeled `retained_unsent` without the proof is not tried again, and
`resume-lane` ends it as any other that may have been delivered.

The answer has `resume.ended` (each with `may_have_been_delivered`) and
`resume.still_held`: each batch that the resume leaves held, and why. The incident names
the exact order. `lane_health.LANE.ended_by_resume` keeps the receipt, and what arrives
later about that batch (its delivery, the end of its turn, its review, the outcome of the
new core) is recorded once in `arrived_later`, without opening the batch again. A resume
also ends the wait before the lane's next offer.

The receipts show the last eight. The outcome of the new core is looked for apart from
them, for up to 32 ended batches (`awaiting_outcome`); one more gives up the oldest, whose
originals stay fenced (`outcomes_given_up`). Only `not_run` releases originals: the entry
says it when every attempt to give the batch to a harness is proven not sent. `dropped`
says that a Stop interrupted its turn, maybe after some work, so its originals stay fenced
and unreviewed. Both are the same whether the outcome comes before a resume or after it. An original that a later batch took is not released either.
`sources_offered_again` is true only if one was released (`sources_released` says how many).

### The places of the cursor

The cursor keeps each attempted original at its exact revision, in 256 places that all the
lanes share. An original takes its place when it is offered, counting those of every batch
with no outcome yet; one that finds none stays to be offered later. So every batch that was
admitted can settle, in any order, also in a store that was over its places already.

From 192 on, the cursor lets go what can never be offered again: mail that is gone, answered
replies, workflows that ended or expired, reports no longer configured, and progress older
than the newest 64 attempted, behind the first one not attempted yet. If it is still full,
the checks stop with `cursor_capacity`, which is an incident with its exact order. A
`resume` or `resume-lane` then keeps everything fenced and gives 256 more places
(`resume.cursor_enlarged`); they go back when the cursor empties.

A batch journaled for a conversation of the new core may offer the task of
`private_projection` or `alerts_repair`. Its text then says how to run that action
(`interaction_controller`, once, before the batch is answered). The batch being held,
taken from the journal and not settled there, stands for the running execution of the
old engine; the exact batch and task revisions, digests, current lane and purpose, the
single retained invocation and the configured time limit are the same. The journal does
not say which turn runs, so another turn of that conversation can name the batch
meanwhile; it reaches the same fixed action, once.

Production 2026-12-20: after a console loop-guard stop the Integradora native
session was unavailable; three Messaging attempts failed in 90 seconds as
`topic_native_session_unavailable`, and the still-current original held the lane
pending for nineteen hours (`retained_batch_undispatched`,
`input_taken_without_offer`), while self-healing could only make the check due.
On a release without this fix, `pause-lane messaging` lets the next check of
another unpaused lane retire the no-longer-current unsent batch; confirm
`retired_unsent` in the store before `resume-lane messaging`.

### Missed physical terminal callbacks

The existing serial maintenance pass observes at most one exact retained owned,
stopping or transferred physical execution with no terminal receipt. It reuses
the eight-second metadata-only native lifecycle reader; full output remains in
its existing collection journal. There is no new scheduler, input, goal mutation,
provider request, replay or inferred result/review. A complete native closure is
committed only while the whole original execution record still matches under
the owning store lock. A later pause/transfer/physical selection wins; missing,
active or uncertain native evidence stays retained. Transferred cancellation
ownership remains transferred after its original physical turn is observed.

This covers boundary-only routed/workflow collections after a lost terminal
callback or listener replacement. Their output is deliberately excluded from
ordinary full-history collection, so output recovery cannot be the only way to
release completed heartbeat execution ownership. Ordinary new attention still
requires current lane, source, native admission and resource checks.


### Additional periodic purposes in Reports

`heartbeat select-review-task GENERATION TASK_JSON` selects up to four bounded
periodic tasks on the existing production review. It does not replace its
(at most sixteen) report sources, original purpose, cadence, next check, counters or funding.
The task contains `id`, `purpose` (actual retained input reference/channel),
`purpose_revision` (empty on submission; the owner resolves it), and
`instructions` (at most8000bytes). Exact same selection is idempotent; changing
an existing task refuses. Global and Reports controls must be paused at the
exact generation with no unresolved native execution or unreviewed pending batch.
Restore only operation-owned unchanged controls afterward. No other goal changes.

The existing Reports tick creates one task revision per review check even when
file snapshots are unchanged. The task's own `heartbeat_source` reader exposes
its retained human original and instructions; the batch's other purpose grants
no substitute authority. Retirement of that task's original suppresses only its
new offers; other sources remain eligible. Pending originals keep their exact
identity across later checks/restarts; no second scheduler or quota reset exists.
New stored tasks require this compatible reader on rollback.

For institutional preservation, reconcile the mapped intake with a durable
per-file/revision cursor and bounded pages. Retain selected originals and upload
receipts in institutional Drive before any authorized disposable-cache cleanup.
A full local cache or editorial backlog must not discard originals or terminate
canonical preservation. Keep recording, publication and editorial selection
separate. The callback is ordinary authorized native work using existing Drive
tools, not live Drive I/O in model-free status/quiet checks. Actual reconciliation,
configuration and subsequent periodic execution require separate receipts.

Periodic task instructions evolve through the same owner with
`heartbeat replace-review-task GENERATION EXPECTED_TASK_REVISION TASK_JSON`.
Read the task revision from status, pause exact Reports/global controls, and
replace only an unchanged task with the same retained purpose. Selection refuses
unresolved executions and pending unreviewed originals. The transaction preserves
all source cursors, report contracts, cadence, counters and funding; stale
replacements never change state. Restore only operation-owned unchanged pauses.
A private viewer projection may be part of its explicitly selected human purpose;
read the owning snapshot schema and run its finite conditional refresh after
meaningful source changes. An unchanged refresh must not grow publication history.

### Operator-selected native host restrictions

Optional `matrix_transport.native_host_restrictions` uses the existing native
`hostRestrictions` shape: named `permissions`, explicit `tools` (name/namespace),
explicit `environment`, and `codeModeLimits` (`maxHeapSizeBytes`,
`maxYieldTimeMs`). All four fields are required when selected. Names, environment
bytes and positive limits retain the native bounds; environment values are
redacted from Debug output. This selection requires the existing configured
financial execution owner, rather than silently doing nothing on another path.

Optional `processLimits` adds `memoryBytes`, `cpuPercent` and `tasks` to that
same captured selection. All are positive, within the existing Linux own-work
maxima (1 GiB, 100% of one CPU, 128 tasks); these are execution constraints, not
account balances or a financial grant. It requires a qualified native reader,
local environment and matching standalone executor in the selected native package.
A reader rejecting this field must never receive a retry with it stripped.

`processLimits.writableStorage` optionally selects an existing operator-owned
filesystem with `root` (absolute, excluding `/`) and `maxBytes` (positive, at most
16 GiB). App captures and forwards this closed selection unchanged for funded
and attempt-only owners; paths are omitted from Debug output. App does not inspect,
allocate, mount, resize or grant access to it. Core44 and successors validate its
actual mount, total capacity and existing write permissions, then keep private
HOME/TMPDIR inside that budget. Select only a qualified matching native package;
an older reader refusal never permits stripping the field or retrying work.
Omission preserves legacy selections. Source support does not select a production
workspace, account, lane or resource allowance.

Core binds one physical turn to one aggregate shared by its private stdio executor,
command descendants and V8 host. Startup captures a private explicit environment
and empty temporary HOME/CODEX_HOME; the existing named permission ceiling is
further narrowed against the host cgroup, user manager and native Codex login.
Tool dispatch reuses that owned environment. Completion, cancellation or the
original allowance deadline closes it even when a step/session reference remains.
Ordinary turns and legacy selections without `processLimits` retain their routes.
Actual full-package and receiving qualification remain deployment outcomes;
configuration or a source check does not prove a released profile.

App captures an owned copy from its private configuration when opening that
execution. The accounting child's closed ready descriptor does not accept these
fields; model output and peer content cannot choose them. Later configuration
changes do not rewrite an active execution. The trusted native callback forwards
them with the same exact cycle, original allowance, usage observations and output
ceiling on `turn/startBoundedIfIdle`. No owner-pipe, signing, account or source
authority is added. Omission preserves ordinary attempt-only and legacy funded
paths; ordinary human starts never select this field. A configured native error
has no retry without restrictions, new allocation or unrestricted fallback.

Use the existing named permissions catalog; this is not a parallel registry.
The base four-field contract is supported by Core31 and successors. Selecting
`processLimits` additionally requires an owner-enabled native reader and its
matching complete package; older closed readers reject it. The retained package
qualification for the base contract is not evidence of that newer receiving
capability. Qualify the coherent owner-enabled package once through
`native-sdk-qualification.yml` before selecting it.

The composed Core/App/signed-journal fixture now selects an empty tool ceiling
and proves the actual provider request exposes no tools while retaining the same
exact attempt usage, settlement and terminal reconciliation. This uses synthetic
accounts/keys and a loopback provider, not a production funding writer or live
body. Exact receiving roots and allowed tool routes, RSS/external/stored-state
limits, startup, provider exposure, real accounting authority and full-profile
adoption remain separate unfinished work. No profile, resource amount or lane
is selected by this source update.


## Self-healing lanes, liveness invariants and inbox owner moves

Production 2026-12-13: the being's mailbox (`compaii@itaca`) moved to the
Claude body on the Integradora cutover, while the producer kept reading the
Codex body's inbox. Every read succeeded and was empty, the mailbox reported
`healthy`, and no offer was made for a week. The finite contract fields were
not the cause (continuous mode ignores them). Status now makes such a lane
visible and the Gateway repairs or reports it by itself.

**Lane health.** Status `producer.lane_health.<lane>` reports, for every
configured and unpaused lane: `invariant` (`ok`/`broken`), `reason`,
`last_check_at_unix_ms`, `last_offer_at_unix_ms`, `last_check_outcome`,
observation and inference contract expiry, mode, `recovery` and `alert`.
Top-level `heartbeat_health` is `healthy` only when no lane is broken, and
`producer.inbox_source_matches_configuration` compares the producer's inbox
owner with `interaction.matrix_transport`.

**Liveness invariants** (first match wins): producer state not `configured`;
finite observation within an hour of expiry (automatic renewal failed);
inference resources neither available nor rate limited; Messaging reads a
different inbox owner than configured (`inbox_source_mismatch`); Messaging
holds taken mail with no offer for 30 minutes, or for the lane's limit where that is longer
(`input_taken_without_offer`); a lane's source failing for its limit (`source_failing`); a batch
undispatched or without an outcome past its bound (above); no check of the lane for its limit
(`checks_stalled`); a
delivery to the general `uncertain` for 30 minutes (`general_delivery_uncertain`, only
while the old engine owns the conversation).

A lane's limit (`lane_health.LANE.late_after_ms`) is the pace at which it really is checked and
ten minutes more: the producer's interval once for each lane that takes turns and, for Reports
with a selected review and no task that looks at a source each time, the interval of that review too.

A source fails for that limit by the lane's own finished checks: from the last that went well, or
from the first that failed if none ever did, to the latest that failed. The checks of another lane
count for nothing here, and only one of its own that goes well ends the incident.

**Alerts.** Each broken lane opens one incident (`heartbeat-<lane>-…`)
through the existing Alerts outbox (the goal-recovery adapter, every minute)
and resolves it automatically when the invariant holds again. A notice changes
no mail and starts no work.

**Self-healing.** Each heartbeat tick first renews a finite observation
contract a day before expiry (or once expired/near its check ceiling): a new
seven-day window and up to 1024 more checks, recorded as an automatic
`observation_window_renewal`. Inference resources are never renewed
automatically (spending authority); an unavailable account is a broken lane
and an incident. A lane broken past its bound (10 minutes; 30 minutes for an
inbox move, so an owner `rebind-inbox` with exclusions goes first) gets one
model-free recovery attempt with exponential back-off (1 minute doubling to
one hour): make the lane's check due now, renew an expired observation
window, or rebind Messaging to the configured inbox owner from that owner's
start. A paused heartbeat or lane is never repaired automatically.

**Busy bound.** Retained mail that has waited 10 minutes behind a busy
Claude-served general takes the next Messaging check: its batch is queued
behind the running turn, never steered into it.

**Owner inbox move.** `heartbeat rebind-inbox GENERATION AFTER [ID,...]`
(owner console only) requires the exact paused generation and no unresolved
execution. It points the producer at the configured inbox owner, seeds that
owner's cursor at `AFTER` (never rebasing an existing cursor) and excludes
the listed message ids from automatic offers (already answered by hand).
Counters, the previous owner's cursor, returns and resources are kept; resume
is separate. An exact repeat observes the retained `inbox_rebind` receipt.

## Single-writer fence and migration hold (#1823, P6a)

When the new core takes over an entry's attention, this engine stops producing for it. It never writes alongside the core.

- **Activation.** Before a migration, the runbook engages the engine flag for the entry (`[engine_flag] topics`, or an owner record). Until then the fence is inert, and status reports `fence.engaged = false`.
- **What is fenced.** Each of these passes begins only while this engine owns the entry and no migration hold is set:
  - the scheduled tick, with its mailbox observation and admission, lane recovery and source check;
  - delivery recovery (its epoch is taken before the slow readiness read, and the reservation that spends an attempt is itself fenced) and terminal recovery;
  - the model's manual inbox read (`inbox_next`) and every Matrix reply (prepare, send, outcome);
  - `rebind-inbox`, and an owner resume (global or lane), which also edits the inventory. Pause and configuration stay available under a hold or another engine's ownership.

  Otherwise the pass does nothing: it consumes no check, moves no cursor and spends nothing.
- **Checked at commit.** Every write of a pass is checked against the ownership epoch (the engine flag's owner revision) that the pass began under:
  - The check runs under a direct admission that is held through the write, so no flip can land between the check and the write.
  - A slow source read that began under one ownership is rejected when it finishes under another, even across old → new → old, because the revision moves on each flip.
  - The receipt projection of a heartbeat reply is fenced the same way.
  - The epoch includes the migration hold's generation, which every set and release increments, and hold changes are serialized with fenced writes in the process. A hold set (or set and released) while a pass runs discards the pass's later writes, with or without an engine flag.
- **Work that continues past a write holds the admission.** A pass holds a direct admission from a return's reservation through its hand-off to the worker, a Matrix reply holds one from preparation to its recorded outcome, and the collector claim before a goal attach holds one through the claim. While it is held no handover reaches rest, so a send already started drains here with its actual receipt or its uncertainty. It is never resent to resolve an unknown outcome.
- **Delivery carries its pass.** A queued heartbeat return carries the epoch of the pass that selected it, and the worker checks it again at its actual admission, for Codex and Claude alike. A flip after the selection refuses it and writes nothing here: it was never submitted, and the row is transferred as it is. A hold set after the enqueue also refuses it, and it is retained unsent here.
- **The #1797 bridge stays the same producer.** While the new core owns the conversation (and no handover of it is in progress), this engine is still the heartbeat's only producer: a pass begins in bridge mode and its batch is journaled for the new core (`new_core::journal_heartbeat`, reviewed once applied) instead of a native turn. The same epoch and hold checks apply to every write; each runs under a bridge reservation in the flag store, granted only while the new core owns the conversation at the pass's revision and no handover is in progress, which holds rest like a direct admission through the journal placement and the local outcome. A pass that began native and finds the new core owning (or the reverse) is fenced, and the return stays retained here. Any other heartbeat return is never journaled to another engine.
- **The producer moves only through the hold.** The producer moves to the new core's attention module only after `heartbeat migration-hold` stops this engine for that conversation (design §9.4): one producer at every instant.
- **Migration hold.** `heartbeat migration-hold REASON` and `heartbeat migration-release` hold every pass, apart from the owner's global and lane pauses. The hold never reads or writes those pauses, so releasing it restores exactly what the owner had chosen.
- **Status:**
  - `producer_engine` (`old`: this engine is the producer until its hold moves it), and `conversation_owner` (`old` or `new`);
  - `fence` (`engaged`, `bridge`, `epoch`, `handover_in_progress`, `hold_generation`, `producing`; a handover in progress is not producing);
  - `migration_hold`;
  - `fence.in_flight` (direct admissions and bridge reservations this engine holds on the entry) and `fence.stopped` (held and drained: nothing of it in flight);
  - `heartbeat_health.state` reads `migration_hold` (stopped), `migration_hold_draining` or `handover_in_progress` while this engine does not produce.
