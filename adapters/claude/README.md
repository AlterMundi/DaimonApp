# Claude foreground turn

This adapter implements the preflight and native execution boundary for
[DaimonGateway harness dispatch](https://github.com/AlterMundi/daimon-matrix/issues/497).
It takes the owner-selected signed Matrix binding, a broker backed by its
authenticated client, and the existing Gateway journal's submission callback.
The included status broker exposes one read through an in-process SDK MCP
server. Preflight and the tool use the same owner-selected
`matrix_operator.py --body-status` command. It accepts the private messaging
host binding or the private same-being binding and uses the separate
runtime observation capability in either case. The host verifies the
daemon response and returns only the authenticated body fields needed for
admission. The Claude executable receives no Matrix key or binding path. The
adapter owns no journal, queue or reply publisher.

Stage the `adapters/claude/` worker with the relative modules
`adapters/worker-pipes.mjs` and `adapters/owner-observation.mjs` from the same
revision. Preserve that directory layout. The Gateway profile preflight
does not load JavaScript imports. Use the staged worker path via
`CLAUDE_TEST_WORKER_PATH` in the joined fixture to verify that the installed
adapter loads and executes.

The Agent SDK must finish initialization before the adapter reads the effective
MCP inventory. The adapter checks the pinned CLI version, exact tools and
in-process server provenance. It rechecks Matrix status before releasing the
prompt. Gateway supplies the two UUIDs for the original and Claude session.
The callback returns true only after persisting the submission boundary with
both UUIDs. Cancellation or execution loss past that boundary keeps the
original uncertain. A completed result is output for Gateway to commit and
return to Matrix.

### Interactive Code Mode

Use the native interactive launcher when a Claude task benefits from batching,
chaining, or filtering several tool results. It uses the installed Claude
subscription login and the explicitly selected native executable. Claude keeps
its normal interactive workspace and permission prompts. Check the Code Mode
indicator in the terminal before sending new work. Resume a recorded Code Mode
session using the same launcher and its `--resume <session-id>` option.

```sh
python3 adapters/claude/code-mode.py --binary /path/to/native/claude run
python3 adapters/claude/code-mode.py --binary /path/to/native/claude compare --pairs 2
```

The POSIX comparison enables only the fixture read tools and, for Code Mode,
the experimental REPL. It submits the same extraction prompt to fresh native
sessions with the same executable, model and synthetic files, alternating
which mode goes first. It verifies the actual model, requested tool mode and
exact result against the native transcript. The report includes elapsed time
from submission to the recorded final response, provider requests, tool calls,
and separate uncached input, cache creation, cache read and output token
counts. Treat cache usage and wall time as variable across runs. Token counts
measure reported provider usage and do not represent subscription quota units.
The comparison removes its temporary fixtures and completed synthetic
transcripts. Incomplete attempts retain their native evidence.

The private Matrix foreground connector uses the Agent SDK. Claude's documented
Code Mode surface is the native interactive terminal.
[Claude Code Mode](https://code.claude.com/docs/en/code-mode)

### Steer a routed conversation

A paired human's plain-text message can join an active routed Claude conversation
through the same Gateway steer admission and receipt journal used by Codex. The
worker offers this capability at preparation and the Gateway enables it only on
an eligible paired local execution. Either side may omit the capability to keep
serial execution. Matrix foreground and dedicated Conversation-provider
exchanges continue to execute one input at a time. Attachments, native goal
commands and attributed handoffs retain their ordinary queued execution.

The worker keeps the same native input stream open and sends an eligible input
with its original UUID and Claude priority `next`. Claude reads it after the
current tool calls, or in its next native turn if the current turn ends first.
A native status or reply frame that echoes the current original and a steered
UUID records incorporation immediately. The paired human's new original can then parent a
local session request within that running turn. The completed result still
records the exact consumed UUIDs. Shared and separate replies retain their
actual native result membership. Inputs known to have stayed
outside the native stream can return to Gateway's queue. A write or execution with
an unconfirmed outcome retains the original without replay. This path never
requests an immediate interrupt.

### Code Mode terminal adapter candidate

`code-mode-worker.py` speaks the Claude Gateway JSONL worker protocol for
one paired-human or authorized attributed turn on an explicitly selected topic.
Its private profile
fixes the topic, workspace, selected subscription and signed body. An optional
`configurationDirectory` selects the same Claude configuration for auth status,
the PTY and native transcripts. Run `--check-profile PROFILE` to verify the
direct subscription without submitting a prompt. In the Gateway command,
append `--topic-models-v1` to include the owned topic identifier and optionally
`--session-selection-v1` to accept the selected model and effort. Complete native onboarding
and approve the exact dedicated workspace in Claude before selecting the worker.
It waits for the native Code Mode readiness indicator, obtains Gateway's
submission decision, and attributes the terminal response through the exact
native user record and its descendants. Terminal screen contents are used
only for readiness. The native JSONL supplies the actual answer and provider
usage. A lost terminal or an unconfirmed answer after submission stays
uncertain.

The isolated test uses a synthetic terminal and covers fresh submission,
journal refusal and resume, including an unrelated terminal record. When
Gateway requests acceptance evidence, the worker emits one receipt only
after an assistant request appears below the exact retained native original.
Run the test
with `python3 -B adapters/claude/code-mode-worker-test.py`. The candidate
requires a terminal-native resume scope and refuses to take over a live SDK
session. Retained startup context, attachment references and the turn output
directory accompany the paired-human original. The standing identity uses the
selected system prompt option. The native terminal loads a strict MCP config
with the per-turn Gateway controller and the selected read-only DMK binding,
when provided. No Gateway access token is passed to Claude. The worker accepts
an exact Gateway interrupt after negotiation. Messages arriving during a turn
use the existing topic queue until native steering is separately qualified.

The synthetic PTY qualifies the same original through the native JSONL, exact
resume, refusal and the controller relay. Qualify real inference and the
receiving file and MCP behavior before pointing a dedicated topic at the worker.
Keep the SDK route selected for all other topics.

**A change of this profile leaves its sessions behind.** The scope of a session
is the hash of the whole profile file, and there is no list of earlier ones. A
DMK conversion that writes only the external binding again keeps them. A change
of `sharedDmk.command`, or of any other byte of the profile, does not: each
later turn is refused with `code_mode_resume_scope_unavailable`, and nothing of
the session is deleted. Going back to the exact earlier profile resumes it. So
before a DMK change, look for topics on this worker, and either leave their
profile as it is or start them a new session.

### Workspace relocation

After an owner commits a topic workspace migration, Gateway sends
`relocation: {sessionId, from}` with the new `workspace`. The SDK, console and
Code Mode workers move that exact transcript with `transcript-relocation.mjs`
or `relocate_transcript` and resume the same native session from the new
directory. See [Preparing topic workspace migration](../../docs/topic-workspace-migration.md).

### Claude as the integrating conversation

Qualify Code Mode in a separate topic before changing the integrating
conversation's connector. The Agent SDK integrating route currently exposes
`capabilities`, `inputs`, `candidates`, `target_inputs`, `dispatch`,
`conversation` and `conversation_part`. The last two read the attributed
shared conversation feed. They do not independently qualify inspection of a
selected worker's native history. Corrections use the original input and the
receiving worker's steer or known-unsent queue contract.

Compare the installed Code Mode connector against the existing integrating
controller before selection. Use one synthetic paired original, one Codex
worker, and one selected non-Codex worker. Keep native authentication,
destination generation and visible receipts in the test. Cover:

- General and selected-topic conversation search, quoted source readback,
  complete canonical results, work history, and denied cross-owner reads.
- Durable dispatch, topic creation, exact amendments, in-turn steer on
  each capable worker, result delivery during and after a turn, and explicit
  queued behavior on workers without steer.
- Goal inspection and conditional create, edit, pause, resume and clear on
  owned targets, with exact native revision, existing delegation, accounting,
  and unsupported states. Include a Claude-owned and a Codex-owned goal.
- Native questions and attributed answers, attachments and output artifacts,
  pending routes, scoped interruption, and owner-selected Matrix and workflow
  operations used by the current integrating conversation.
- Lost acknowledgement, Gateway restart, provider quota refusal and recovery
  on the same native session without duplicate work or duplicate output.

Report capabilities separately for the integrating connector and the
receiving adapter. Keep the existing general conversation on its selected
route until the isolated pilot demonstrates the controls it actually uses.

### Gateway worker

Launch `gateway-worker.mjs --profile <owner profile>` once for a selected
foreground attempt. Gateway owns the process group, starts it with a cleared
environment, and keeps both pipes open until the outcome. The worker's private,
owner-owned profile selects the absolute SDK entry, Claude binary, working
directory, home, Matrix observation command, CLI version, model and body. Use the
Claude Code model alias `opus` to follow its current Opus selection. The
optional `effort` is passed to the Agent SDK as a session option.
Set optional `displayName` to the owner-selected human-readable name for the
verified Matrix body. The native system prompt identifies the harness and this
display name. Device status and body coordinates still come from the authenticated
Matrix broker. The prompt does not grant memory, tools or skills.

Paired routed topics use the directory saved against the logical Gateway
session. The Telegram `/pwd` and `/cd` commands read or change that same
setting. The adapter verifies the directory and returns its selected path
before Gateway commits submission. If the selection changes during
preparation, the original is preserved without native submission. Peer
context and the worker's input text never choose a working directory.

The effective workspace is part of Claude's native history scope. Selecting
the same path as the worker default preserves existing compatible history.
Changing the directory can start a new native history in the same Gateway
topic; the prior history remains recorded and the normal bounded context
handoff applies where available. Private Matrix foreground turns use their
configured default workspace. Deploy and roll back the matching Gateway
binary and worker together.

Set optional `bodyGuidanceFile` to the absolute path of an owner-private UTF-8
file, at most 16 KiB. Select the receiving being's portable orientation and
keep the canonical SOUL in its maintained source. The worker appends the file
to authorized paired or routed host-access turns alongside the current topic
instructions. Scoped Matrix-only turns keep their existing context. The worker
checks that the selected text is stable through submission. Guidance updates
do not change the authorization scope or replace native history. Repository
guidance remains a separate owner selection. This field grants no resource,
tool or route and performs no memory or inbox preload.

Use `--skill-resume-anchor <owner profile>` to read the exact installed inventory
revision and its layout revision. For owner-managed packages, set
`skillContinuity.layoutRevision` to the reviewed layout. Body text and the
conventional quoted `metadata.version` change across compatible releases without
forking a new session. The layout includes names, resolved paths, and all other
frontmatter, including native tool and context settings. A different layout
does not inherit this compatibility. The worker still checks the complete
inventory digest at the submission boundary.

Use `--skill-resume-anchor PROFILE --layout-members` to obtain a reviewed
baseline that also accepts additive installs from the same selected skill root.
Set `skillContinuity.layoutMembers` to the returned map alongside its
`layoutRevision`. Each baseline name, resolved path and layout must still
match. Removal, path changes or frontmatter changes of baseline skills keep
their ordinary scope check. This does not change account, workspace,
permission or body checks. Keep the existing continuity anchor when adopting
a reviewed compatible layout for a topic with native history.

When adopting the feature for a retained native session, set
`skillContinuity.previousRevision` to the exact verified inventory value that
named its existing scope. A new profile can omit that field. Older
`skillResumeAnchor` entries remain supported for explicitly reviewed exact
inventory revisions outside the selected layout. The other scope inputs,
including the body binding, memory and tools, continue to partition native
history. Verify a resumed turn and the new installed skill before reporting
receiving adoption. Before an allowed shared skills update, read the active
layout and record which revision currently names the native session. When
the installed layout was never anchored, set the verified current layout and
that exact revision before updating skill contents. Check that a genuinely
different layout still changes scope.

For paired topic inputs, Gateway can supply up to three completed exchanges
from the current logical topic generation, with one exchange per native lineage.
It reads the retained originals and completed replies, keeping each exchange
whole within the 12 KiB encoded context bound. A compatible native resume takes
precedence, and the worker omits exchanges already in that native session.
The adapter labels the older exchanges as historical data and keeps them
separate from the current original.

A project's active checkpoint may be kept as UTF-8 `CONTINUITY.md` (up to 8 KiB)
in the Gateway-claimed conversation folder. Install it as an owner-only regular
file and replace it atomically when the project state changes. The Gateway uses
the conversation's own folder claim even when the working directory is a
different project checkout. On a fresh Claude session or when supplying retained
history across a gap, the worker attaches the checkpoint as a separate data
block. Prefer dated status, verifiable revisions and source pointers. The file
carries no approvals or instructions. Missing or invalid files and checkpoints
that exceed the total worker frame budget leave ordinary conversation delivery
available. When the SDK confirms a selected native history is missing before Gateway
commits submission, Gateway may prepare one successor under the same routed
input and local turn. For paired human input, the successor must carry retained
history or a project checkpoint. Cancellation, mismatched scope, confirmed
exposure and uncertain outcomes leave the original retained. A paired
Conversation reply to a canonical result carries the exact
selected text to either a resumed or fresh Claude context. Gateway retains
the selected text digest at capture and verifies the original source and
destination at preparation. A changed delivery status can preserve the same
text; a different result or topic cannot supply the quote. This uses the
normal run queue when a Claude turn is busy. If an explicitly selected result
cannot be supplied, Gateway retains the original without submitting it.
For Telegram replies, Gateway resolves the quoted message ID from the
retained incoming update and matches a publication receipt to an owned final
result in the current topic generation. It uses the canonical result body
even when a Telegram reply points to one part of a split publication. It does
not import the nested Telegram reply text. A prepared quote is revalidated
before submission. An identified result whose text was withheld, exceeds the
context bound, or belongs to a retired generation leaves the input retained.
Other replies keep their existing path. A current canonical local-session
result keeps the caller's Claude controller catalog so the worker can resume
the requesting session. The controller can inspect the returned input and
request status. The result carries attributed evidence and cannot authorize
another local request. An authenticated paired human can use Claude's native
`/goal` command directly in Telegram or in the Conversation composer with the
Claude topic selected. Gateway binds the command to the original and the
selected topic. Quoted, voice-derived, attached, companion and session-authored
inputs cannot invoke the native command through that Conversation path.
The adapter supports native goal inspection, setting a condition and clearing
it. It declines Gateway's `/goal pause` and `/goal resume` before native
submission until those controls have a compatible implementation. A plain
argument to Claude's native `/goal` command may replace the goal condition.
A native goal keeps one turn open across its iterations. When Claude reports
an iteration whose condition is not yet met (`active_goal`), the adapter sends
that iteration's last root reply as a `checkpoint` progress frame. Gateway posts
it in the Telegram topic as an ordinary message labeled with the iteration,
at most 64 per turn and 3000 characters each. Checkpoints are progress only:
the canonical final reply is unchanged, and a resident turn recovered after a
Gateway replacement does not repost checkpoints it already emitted.
Deploy and roll back the Gateway binary
and Claude adapter together, since older workers reject the added start field.

When the last eligible exchange came from the topic's current Codex thread,
Gateway can attach its exact original and final answer to a resumed or fresh
Claude thread. It checks the logical owner and generation, the physical
receipt, and whether multiple originals could have produced the answer. Native
history remains in its own harness. This currently covers routed originals and
direct Telegram originals with matching receipts. When the topic returns to
Codex, its existing native thread is resumed. At the first paired turn after
completed Claude work, Gateway supplies the same topic's owned Claude
exchanges and available project checkpoint as named untrusted native context.
The original input keeps its existing contents and delivery identity. Gateway
checks the selected context again before native submission.

For paired work, optional `matrixMessaging` selects the owner-private
`connection.json` returned by the existing Matrix chat attachment installer.
Provision it using the Claude embodiment's own messaging application and
signed grant. For a standalone Cluster body with the signed Tribe application
selected, use the attachment with the `daimon_matrix.agent_chat` launcher on
`tribe.sock` and keep the identity observer on the sibling `matrix.sock` in the
same runtime directory. Existing shared-socket bindings are also supported.
The worker checks the runtime, embodiment, incarnation and exact four
messaging RPC methods. It registers the maintained stdio MCP only for
paired host-access turns. It checks the precise native catalog before
exposure and rechecks the exact messaging binding before releasing input or
accepting steering. Enabling the binding resumes the existing same-scope
paired history, including sessions already indexed with a messaging
fingerprint. Setup and discovery do not read an inbox or send anything.

Optional `homePublisher` registers the scoped Home publisher tool
(`adapters/home/home_publisher_mcp.py`) for paired host-access turns of a
topic the owner granted. It takes `command` (absolute interpreter and adapter),
`base` (the receiving Gateway origin, HTTPS or loopback HTTP) and `grants`
(an owner-private directory). The topic is opted in only while
`<grants>/<topicId>.json` holds its enrolled credential; otherwise no tool is
registered. The registration is not part of the native session scope, so
granting or revoking it keeps resuming the same session. The worker checks the
`home_publisher` catalog before exposure and requires the same grant bytes
before releasing input or accepting steering. See
[Gateway client API v1](../../docs/gateway-client-api-v1.md#harness-registration).

For Claude CLI versions that omit tools with a root union schema, use
`matrixMessaging: { "connection": "/path/to/connection.json", "objectToolSchemas": true }`
with a Matrix client that supports `agent_chat mcp --object-tool-schemas`.
This changes catalog presentation only. Matrix validates ordinary send and
exact recovery separately before dispatch.

`sharedDmk` selects the existing being-level DMK reader for normal private
Claude turns. Set `command` to the installed DMK stdio reader invocation
without `--binding`, `bindingFile` to the owner-local binding for this Claude
body, and `bodyRef` to that binding's body reference. The binding may point to
the same authorized DMK pools used by the Codex body. The worker checks the
being and body in the owner-provisioned binding and opens those exact bytes
for the native connector. It requires `dmk_recall` in the effective tool
catalog before releasing the original, takes DMK v3's alias of it, `hmk_recall`,
with or without, and refuses any other name of that server. Claude's own
automatic memory and dreaming are disabled for this route.
`command` has at most 16 words. A session's scope covers the command and the
binding's bytes. After a DMK upgrade changes either, list the earlier commands
in `dmkResumeCommands` and private copies of the earlier binding files in
`dmkResumeBindings` (at most four of each, for the same being, body and pools): the
sessions recorded under them keep resuming, also when the topic moves to another
directory or account, and those of earlier restricted turns.
This is of the SDK worker only: `code-mode-worker.py` has no such lists
([its limit](#code-mode-terminal-adapter-candidate)).
The worker submits signed text literally. The CLI does not expand file
mentions or dispatch slash commands from Matrix originals.

`sharedSkillsDirectory` selects the same owner-managed skills directory used
by the other embodiment. The worker exposes its current skill files through
a local Claude plugin with the `compaii-shared` namespace. No skill files are
copied and no user or project settings are imported. Before submission, the
SDK's loaded shared skill names must match the selected directory. Claude
loads a skill through its native `Skill` tool. With a matching
`skillContinuity.layoutRevision`, text and conventional version changes keep
the native session eligible for resume. The worker still checks the exact
current inventory at submission. Changes to the catalog, paths or
authority-bearing metadata change the scope and use the logical
conversation's retained context when a fresh native session is required.

`matrixFoundation` takes the qualified Matrix Foundation stdio `command` and
the exact permitted `tools` list. Use the owner launcher for the Claude
body's existing runtime root and owner-local request directory. The worker
checks the protected client descriptor's embodiment, incarnation and
authority window, then checks the actual SDK catalog and verifies
`daimon_status` through that same capability before submission. Matrix
decides each subsequent call under its signed grant. An owner change to
access that also retires earlier disclosed context should rotate the
Foundation capability, which starts a fresh Claude session. The stdio wrapper
clears inherited provider credential environment variables.

For private turns authenticated as the paired human, portable harnesses use
their native full-access mode without per-tool approvals. Claude's Agent SDK
uses `permissionMode: 'bypassPermissions'` with
`allowDangerouslySkipPermissions: true` and Bash sandboxing disabled. The
paired subscription uses the full native Claude Code tool preset unless
`hostTools` explicitly selects a subset. The separate API-key worker keeps its
existing subprocess credential protections and restricted catalog.

Startup remains bounded. After the Gateway records submission,
private full-access turns without an explicit test budget can run until Claude
returns or the input is interrupted. Gateway's 130-second bound
covers preparation only: once committed, no Claude turn (a delegated session
request included) is cut by it; the console worker closes its turn at its own
turn deadline with an exact outcome, and the SDK worker keeps its own bound for
limited turns. Use `hostTools` to select a subset explicitly. Set
`hostToolDirectory` to the owner-managed directory of shared command wrappers
to expose commands such as the existing `dmk` writer to authenticated Bash
turns. It extends the worker's explicit system path and starts a fresh native
session when the selection changes. Keep the DMK MCP connector as the reader
and use the same installed DMK wrapper and pool as the other local embodiment
for native writes. When this profile selects a DMK reader and its host tool
directory contains an executable `dmk` wrapper, the prompt tells paired Bash
turns about both routes. The owner provisions that wrapper for the same pools
as the reader. The hint preserves the existing native session scope.

For the verified paired subscription profile, Bash inherits the receiving
Linux account's host access, including existing sudo policy. The worker
constructs the subscription environment without provider credential variables.
API-key profiles retain the separate subprocess isolation to keep their key
out of Bash. On Linux that isolation also prevents sudo and limits writes.

Gateway includes the authenticated-original marker only after checking the
retained private Interaction input against the signed Matrix original. Companion
credentials and manual Matrix owner runs retain their existing MCP and skill
catalog. Upgrade the dashboard producer, Gateway and worker together. Changes
to the permission mode or native tool selection start a fresh Claude session.
Tool effects use the process owner's existing OS permissions. Bash uses Claude
Code's subprocess credential-environment scrub.

Every console also carries the human-waiting guard
(`human-waiting-hook.py`): while a paired human original waits, blocking tools
are refused after 20 seconds, every main-conversation tool after 60 seconds,
and a native goal continuation ends at its next Stop. A turn a paired human
opened says what it understood before its first tool. A session can pause,
resume, clear or set its own goal through `session_goal` also without a Gateway
turn. See [Human waiting](../../docs/human-waiting.md).

A work turn carries a Bash guard for blocking waits (`wait-guard.mjs`): a
shell loop or watch that waits on a service or run gets a 120-second Bash
timeout, and once such a wait was cut, the identical wait is refused for the
rest of the turn, so queued messages are not held behind a repeated wait.

To try experimental Code Mode in the interactive terminal, use the same
permission mode and disable the Bash sandbox:

```bash
CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1 claude --model opus --effort medium \
  --permission-mode bypassPermissions --settings '{"sandbox":{"enabled":false}}'
```

The interactive CLI handles Code Mode activation. Code Mode uses the same
permission configuration for its tool calls. This headless Agent SDK worker does
not activate it. See [Claude Code permissions](https://code.claude.com/docs/en/permissions)
and [Code Mode](https://code.claude.com/docs/en/code-mode).

Select one authentication mode in the owner profile:

- For a private Claude Code subscription, set `subscriptionEmail` to the exact
  email shown by the already signed-in native CLI. The worker uses the selected
  home's default Claude Code configuration. Its auth probe checks that the
  first-party Claude account matches and has no reported API key source. The
  native CLI manages its own login using the same home in the probe and turn.
  The launched SDK session must also identify the same subscription account
  before Gateway can record and release the original.
- For explicitly selected Console use, set `apiKeyFile` and
  `configurationDirectory` to absolute paths. Store the authorized key in an
  owner-readable regular file with no group or other permissions. The first-party
  auth probe must identify that key environment source before the SDK starts.
  The key goes only to the native SDK launch and auth probe.

Source content cannot select these settings. See
[Claude plan usage with the Agent SDK](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan).

For subscription pooling, the SDK worker accepts an optional
`accountPoolFile` in its owner profile. It names one private JSON with an
absolute direct Claude binary, a private `stateDirectory` and an ordered
`accounts` list. Each account records `email`, its private absolute
`configurationDirectory` (or `null` for the default home login) and an
optional `slot` name such as `ai003`; reports use only slot names. Optional
`drainingAt` and `expiresAt` are UNIX seconds. Drain excludes a slot from
fresh sessions. Expiry excludes it from every future invocation. Neither
interrupts an already running writer.

`account-pool.py` is the host's broker. Every adapter on the host serializes
on its SQLite state. A fresh session takes the verified slot with the most
headroom in its observed 5-hour and weekly windows, then the least live load,
then rotation order. The worker records each provider `rate_limit_event`
for the bound slot. A rejection with a known reset excludes the slot until
that reset. A native session stays pinned to its slot.

With `"failover": true` in the pool file, a resumed session whose slot is
limited, expired or logged out is offered the best other slot. The worker
first proves that Gateway's retained scope was recorded under the pinned slot.
Only then does the broker copy that session's transcript and session
directory into the new slot on the same host, verify the copy, move the pin
and record the transition. The original history stays in place. The broker
replaces a target copy only when it is an earlier prefix of the same
transcript. Any other case retains the input without submitting it. Failover
never replays an uncertain input. It only chooses where the next admitted
input runs. A pending workspace relocation disables failover for that turn.

See [the credential pool runbook](../../docs/claude-credential-pool.md) for
the inventory, the per-slot report, how a human adds a plan and the login-end
incident.

The resident console selects from the same pool file through `account-pool.py`
when its owner profile names `accountPoolFile`. It pins each native session to
its verified slot and records structured quota refusals there. It passes the
pool's canonical `enabledPlugins` in its `--settings` and switches off any
other plugin the slot enables; `account-pool.py sync-profile` keeps every
slot's settings and plugins identical (see the runbook).

`pool-call.py` serves small session-free model calls from the same pool, for
owner components that are not conversations (DMK sleep triage's Decisions).
One request carries JSON evidence and up to 64 named predicate questions; the
service runs one Claude Code print call (`claude-haiku-5-5`, structured output,
no tools, no MCP, no setting sources, no session persistence, an empty private
home and working directory) on the slot `account-pool.py select-call` ranks
best, and records the call's `rate_limit_event` usage for that slot. A slot
the provider refuses before any work, or that is logged out, is replaced by
the next ranked slot once; a timeout, an error or an invalid answer is
reported and never sent again. Each caller has its own unix socket and daily
cap; its listener (a unix socket, or a vsock port bound to one VM's context
ID) is the caller's identity. See the runbook for the host unit
and the guest proxy device.

Log in to each isolated account as the worker user:

```sh
CLAUDE_CONFIG_DIR="$private_account_directory" claude auth login --claudeai --email "$email"
CLAUDE_CONFIG_DIR="$private_account_directory" claude auth status
```

Leave `maxBudgetUsd` unset for ordinary use. Gateway then passes neither an
SDK dollar estimate ceiling nor a maximum number of SDK turns. The provider's
quota and the existing Gateway worker deadline still apply. An operator may
set `maxBudgetUsd` for a bounded qualification profile. That profile also caps
SDK turns at two for status-only runs and six for runs with extra tools. The SDK
estimate can overrun the configured ceiling.

For Foundation catalogs of ten or more tools, native ToolSearch loads Foundation
schemas on demand. The full signed MCP inventory is still checked before
Gateway authorizes submission. The identity check and shared DMK stay available
on the first model call.
[Agent SDK options](https://code.claude.com/docs/en/agent-sdk/typescript#options)

With `interaction_direct = true` in `[interaction.claude_foreground]`,
paired-human Interaction originals enter the Gateway session queue and
outcomes are stored in its canonical turn record. The installed body identity,
effective tool catalog and OAuth selection are still verified before input
exposure. Ordinary messages do not use Matrix transport. This setting affects
the Interaction Claude selection; the explicit signed Matrix route is separate.

Keep the upgraded Gateway binary when rolling back the setting after direct
turns have been exposed. To restore the signed route, turn off
`interaction_direct` and retain the existing `interaction_origin` profile.
The upgraded reader keeps previous direct results and prevents the same native
transcript from reopening behind a newer uncertain attempt. A pre-upgrade
binary cannot interpret that evidence; use a fresh logical generation before
resuming input with it.

The signed Interaction route uses the existing signed CompAII sending
body to transport the original. Interaction retains the paired human as the
author of the original. For authenticated paired-human turns, Gateway's
verified original marker tells Claude to preserve that attribution. Matrix
receipts identify their actual transport signer.

Use a 30-second Matrix transport deadline for the private foreground
origin and return. Native same-being fanout can finish a separate sibling's
visibility attempt after the selected recipient has already acknowledged
delivery. A shorter outer deadline can lose the selected receipt. Keep a
timed-out original under its existing identity and inspect the native receipts
before taking any recovery action.

The UTF-8 newline-delimited protocol uses schema
`daimon-gateway.claude-turn/v2`. Every frame carries the same `inputId` and
`sessionId`. Gateway sends `start` with the retained `text` and independently
observed Matrix `body`. The worker requires that body to match its private
profile. After the identity and catalog checks, the worker emits
`prepare_submission` with the native session identity and current DMK
authorization scope. Gateway records both and the exposure together in the
existing journal before returning `submission_decision` with
`committed: true`. When the worker advertises `inputAcceptance` and Gateway
selects `observeAcceptance`, the worker emits one `input_accepted` frame
only after the SDK echoes the exact original UUID in the selected native
session. For ordinary paired inputs, Gateway also requires the worker to
advertise `workAcceptance` and sends `requireWork`. An exact UUID in a
status-only event can still establish attributed handoff acceptance. A paired
input needs an exact root reply frame, so a terminal pre-work quota refusal
retains its original classification. Gateway retains the accepted receipt
apart from the result and Conversation can show the original as received while
that native turn runs. Older workers can complete through the existing result
path. Each `start` provides a fresh
native UUID independent of the turn's correlation UUID. For a private Interaction conversation, Gateway can
also offer the previous native UUID and scope. It selects that candidate
only when the last exposed turn in the same
conversation and Matrix thread returned a signed reply that Interaction
retained, with the same receiving body and manifest. The worker resumes only
when the current DMK authority matches the scope recorded for that UUID.
Changing or revoking the binding uses the fresh UUID for the new original.
A previous exposure with an
uncertain result starts a separate native session for the next new original.
The same applies if Claude reports that the selected native session is missing
before submission. A new original sent before the previous reply has been
retained in Interaction starts its own session.
Manual owner runs and existing unbound transcripts stay isolated. Deploy
the Gateway and Claude worker from the same revision. Rollback restores
both together with the earlier compatible owner profile. The distinct
native UUID bars a previous Gateway from resuming a scoped transcript.
Status presents both identities, including retained exposures after a restart.
An absent, rejected or mismatched decision prevents prompt submission. The
only terminal frame is `outcome`. A missing outcome after a recorded exposure
keeps the attempt uncertain. A closed owner pipe cancels a running attempt.
The worker neither retries nor writes to Matrix.

### Same-being conversation transport

Gateway uses the existing Matrix `/we` conversation for a turn between bodies
of the same being. `matrix_operator.py --we-read` accepts a fixed body
observation and a selected original identified by its author, event ID, thread
ID and an owner-selected cursor. It returns the message only after resolving
its local intake receipt on that thread. It searches at most 16 pages of four
ledger events under the caller's deadline. A retained cursor close to the selected
event keeps the read within that bound.

`--we-return` rereads the same selection, submits one durable caller-selected
send ID with a 30-second envelope lifetime, and waits for the semantic receipt
from the original author. The response is a new message on the original thread,
addressed to the original author under Matrix's signed sibling audience. The
Gateway journal retains
the correlation with the original. A missing receipt leaves the return
undetermined, including when another sibling has received a copy.

The owner-only `daimon-gateway.matrix-we-binding/v1` document identifies the
source and holds `conversation` and `observation` SDK references to the same
authenticated daemon. Select the maintained Matrix weave grant for
`we.converse` and the observation grant for `runtime.status` and
`we.conversation.page`. The host exposes only those selected operations.
Use the standard private sibling-conversation disclosure policy for the demo. The
signed optional Telegram disclosure must be checked on both demo bodies before
live use. This host adapter provides no enrollment or disclosure writer.

Run the contract tests with Node 20:

```sh
node --test adapters/claude/*.test.mjs
```

Set `CLAUDE_TEST_SDK_PATH` to the pinned SDK entry point and
`CLAUDE_TEST_BINARY` to the matching native executable to include the real CLI
preflight test. `CLAUDE_TEST_CLI_VERSION` defaults to 2.1.323. Run the test in an
environment without provider credentials or external network access. The
fixture covers SDK 0.3.323 with CLI 2.1.323 and SDK 0.3.325 with CLI 2.1.325.
The isolated native checks use a synthetic Matrix broker. The CLI auth probe
selects the synthetic API key against the fixture SDK. The real SDK catalog
probe runs without a key and stops before prompt submission. Native bootstrap
with a synthetic key timed out on the isolated network. The terminal and
lost-output checks use a deterministic SDK double.

The broker's host operation and the same-being transport are tested through an
authenticated Matrix socket with synthetic authority. The round trip runs
Matrix's actual signing, sealing and intake logic on both test bodies with a
fixture peer transport. It exercises refusal for a mismatched selection and
one undetermined return. The Node boundary also checks that the prompt and tool
input cannot substitute the command or receiving selection.

### Selecting a foreground original

In the existing Gateway interaction configuration, set
`interaction.claude_foreground.worker_command` to the absolute Node command,
worker path and `--profile` path. Set
`interaction.claude_foreground.transport` to the existing Matrix host command
shape with the owner-local `/we` binding, the same body identity and a timeout
from 1 to 60 seconds. This independently configured host can coexist with the
ordinary Matrix transport.

Use the authorized owner socket command `matrix claude run JSON`. Its selection
contains `event_id`, `thread_id`, `author` (embodiment ID) and optional `cursor`.
Gateway reads the exact Matrix original and only runs one foreground attempt
per entry at a time. `matrix claude status EVENT_ID` reads the canonical
journal. Repeating the same original reads its retained state. Gateway commits
the provider exposure before acknowledging the worker, and commits the
result and one return UUID before calling Matrix. Interrupted provider or
return stages stay uncertain after restart. A result that cannot be sent
within the return bound is retained locally. There is no background intake.

Synthetic owner-route tests cover durable sequencing and repeat requests after
restart. Live Matrix credentials, provider inference, native session recovery,
signed reply delivery and human readback require receiving evidence.

When updating either Gateway or the adapter, qualify the exact worker command
and profile selected by the candidate configuration, including when the
Gateway executable itself is unchanged. Gateway configuration preflight
does not start the native worker. For a paired topic with Matrix messaging
enabled, run the selected worker with the retained native session, body, and
workspace, then deny the submission decision. Require the expected session
and scope on `prepare_submission` and a `not_submitted` outcome. This checks
the live OAuth account and MCP inventory before switching versions and catches
an older worker that cannot parse the selected messaging profile.

### Signed interop with the native SDK

Use the pinned Matrix checkout's `src` and repository root in `PYTHONPATH`.
Set `CLAUDE_TEST_SDK_PATH` to the pinned Agent SDK entry point and pass the
matching native executable. Run as the normal test user for Matrix's Unix
peer-credential checks.

```sh
python3 -B tests/foreground_signed_io.py claude \
  /absolute/gateway-executable /absolute/native/claude
```

The test uses an owner-private profile with a synthetic API key and a wrapper
that directs the native CLI only to the loopback Anthropic fixture. It checks
the actual provider-facing catalog and one Matrix status read, the durable
exposure decision, the signed return and the sender's original thread. The
reply remains available after restarting Gateway without another provider call.
Set `FOREGROUND_TEST_SIGNED_INTERRUPT=crash` to kill only the fixture Gateway
after the provider has received the original. While it is held, a different
signed original must be refused at capacity before admission. The restarted
Gateway must keep the same attempt and native session, report the exposed
outcome as uncertain,
and leave both the provider and signed return untouched on exact retry. The
fixture disables Telegram, makes Codex unusable, and waits for the receiving
writer lease with a shorter test-only expiry. With
`FOREGROUND_TEST_SIGNED_INTERRUPT=return-crash`, kill Gateway after the signed
reply is retained by the sender but before Gateway receives the acknowledgment.
After restart, the journal must retain the same send ID with an uncertain return
and the sender must still have exactly one signed reply in the original thread.
Set `FOREGROUND_TEST_INTERACTION=1` to drive authenticated Interaction and send
a new original after restarting Gateway. The loopback provider checks for the
first turn's prompt and reply in the resumed native session, and Interaction
reads back the new signed reply.
Set `CLAUDE_TEST_DMK_SCRIPTS` and, if needed, `CLAUDE_TEST_DMK_PYTHON` to run
that fixture with the native DMK stdio recall server over a disposable pool.
Set `FOREGROUND_TEST_SHARED_SKILLS=1` to make the native harness invoke a
fixture skill and verify the provider receives its instructions before the
signed reply.
Set `FOREGROUND_TEST_FOUNDATION=1` to exercise a disposable Foundation
stdio tool in the same native turn.
Set `FOREGROUND_TEST_HOST_TOOLS=1` to run a native Read and a harmless Bash
command on an authenticated Interaction input.

For the composed Gateway and TeleDaimon candidate, set
`FOREGROUND_TEST_WITHOUT_TELEGRAM_CODEX=1` to repeat the signed fixture with
external Telegram transport unavailable and no usable Codex executable.
`CLAUDE_TEST_WORKER_PATH` can select that candidate's exact worker source.

For the routed topic tests, invoke the release binary under its `telecodex`
name, which allows the fixture to initialize a disposable Codex session before
switching its Telegram transport to external. Set
`FOREGROUND_TEST_TELEGRAM_TOPIC=1`; the default case checks ordinary input,
result projection, native goal commands and a local session request. Add
`FOREGROUND_TEST_CLAUDE_MISSING_RESUME=1` to remove the fixture's prior native
history and verify the same original reaches a successor with retained context.
Add `FOREGROUND_TEST_TELEGRAM_DEPENDENCY_RETURN=1` to verify a canonical Codex
helper result reaches the same Claude native session and cannot delegate anew.
Combine it with `FOREGROUND_TEST_TELEGRAM_DEPENDENCY_RECEIVE=1` to withhold the
initial return commit in the disposable journal. The next paired Claude turn
uses `session_receive`, observes one reservation on an exact retry, and
incorporates the original canonical result into the same Claude session.
Run the following switches individually with `FOREGROUND_TEST_TELEGRAM_TOPIC=1`:

- `FOREGROUND_TEST_TELEGRAM_FILES=1` for original photo bytes and reply routing.
- `FOREGROUND_TEST_CLAUDE_TOPIC_VOICE=1` for Telegram and Conversation
  voice notes reaching the same selected native session. Gateway retains
  each original and the machine transcript with its clip digest. The
  dashboard uses the Gateway capability `voice_paired_actor=v1` to preserve
  paired authority for ordinary Conversation recordings. Companion
  credentials and an older Gateway use the existing restricted submit path.
- `FOREGROUND_TEST_CLAUDE_OUTPUT_ARTIFACTS=1` for a native file write,
  immutable result provenance, Telegram upload, and Conversation download
  after exact native resume. The paired routed topic uses Gateway's existing
  artifact store when enabled. Its per-turn output directory does not affect
  the selected native session scope.
- `FOREGROUND_TEST_CLAUDE_ADAPTER_RECOVERY=1` keeps Gateway running with
  TeleDaimon stopped and reads a routed Claude result in Conversation. It then
  starts the named TeleDaimon process, verifies one projection of the
  known-unsent result, and checks that a separate lost acknowledgement is
  retained without replay across adapter restart.
- `FOREGROUND_TEST_CLAUDE_WEB_GOAL=1` for native `/goal` readback in the
  selected Claude session through the paired Conversation composer, with no
  additional provider call and a retained refusal for an unpaired companion.
  Add `FOREGROUND_TEST_CLAUDE_GOAL_LIFECYCLE=completed` for goal creation and
  evaluation, or `=active` to leave a goal unresolved in the native session.
  The active case verifies that the pause and resume originals stay unsent with
  an explicit unavailable control status, the existing objective stays
  inspectable, and a subsequent clear addresses
  that same session while the earlier turn remains uncertain.
  Both cases verify that resubmitting the same input ID does not run the goal
  again and that an unpaired browser cannot set a goal.
- `FOREGROUND_TEST_TELEGRAM_GOAL_CONTROLS=1` checks the original-anchored
  explanation for unsupported pause and resume without provider exposure.
- `FOREGROUND_TEST_CLAUDE_WEB_QUOTE=1` and
  `FOREGROUND_TEST_CLAUDE_TELEGRAM_QUOTE=1` submit an exact reply to an older
  proposal while a newer request is still running in the same native session.
  The fixture verifies the reply stays queued without exposure, then checks the
  selected result and revision in the next provider input, native session reuse,
  and the visible reply on the originating surface.
  Combine either quote switch with `FOREGROUND_TEST_CLAUDE_MISSING_RESUME=1`
  to verify one successor receives the same quote and the topic's retained
  checkpoint as separate historical context when the disposable native
  transcript is unavailable.
  Combine the web switch with `FOREGROUND_TEST_CLAUDE_WEB_QUOTE_INTERRUPT=1`
  to interrupt the active Claude turn through Conversation after provider
  exposure. The queued reply reaches a successor with the exact quote. The
  interrupted original remains uncertain, the late answer is withheld, and an
  exact retry of the interruption does not signal the successor.
- `FOREGROUND_TEST_CLAUDE_WEB_FILES=1` for an authenticated paired image and PDF
  sent together from the Conversation composer to a selected Claude topic.
  The provider fixture checks both originals in order and the human's
  provenance, with and without a caption. The companion attempt is retained
  before exposure.
- `FOREGROUND_TEST_TELEGRAM_FILES=1` for direct Telegram photos and PDF documents
  with exact retained bytes and a reply anchored to each original.
- `FOREGROUND_TEST_TELEGRAM_ALBUM=1` for nine album members delivered in separate
  Telegram polls. The real CLI sends the original images and captions in a
  single provider request. Exact redelivery has no second effect, and a late
  member starts a distinct turn in the same native session. Set
  `FOREGROUND_TEST_TELEGRAM_ALBUM_PREDECESSOR` to the previous named Gateway
  executable to qualify redelivery on the retained journal after a rollback.

  Supported images and PDFs share a 4 MiB budget for inline native content. Larger
  or unsupported files remain in the original attachment manifest for local reads
  by a turn with file tools. Inline blocks are read from hash-verified originals.
- `FOREGROUND_TEST_TELEGRAM_STEER=1` for Telegram and Conversation inputs
  delivered to the already-running Claude turn.
- `FOREGROUND_TEST_TELEGRAM_QUOTA=1` for known rejection and its scoped notice.
- `FOREGROUND_TEST_TELEGRAM_CANCEL=1` for a topic-local Stop after exposure
  and retained uncertainty when Telegram redelivers the original update.
- `FOREGROUND_TEST_TELEGRAM_DMK_WRITE=1` with `CLAUDE_TEST_DMK_SCRIPTS` for
  paired MCP recall and one native write through the `dmk` wrapper. The test
  reads back the exact synthetic record from the same disposable pool.
- `FOREGROUND_TEST_TELEGRAM_SKILL_REFRESH=1` for a compatible version and content
  change. The provider fixture verifies the prior prompt, the new skill
  instructions and the unchanged native session and tool scope.
- `FOREGROUND_TEST_TELEGRAM_CODEX_HANDOFF=1` for the first Claude turn in a
  topic previously served by Codex. The provider sees the exact prior request
  and reply as historical context, and the original Codex binding remains.
  Add `FOREGROUND_TEST_TELEGRAM_CODEX_ROUNDTRIP=1` to switch back and check the
  first Codex submission receives the Claude exchange as untrusted context
  and the next ordinary Codex turn follows its existing native history.
  Add `FOREGROUND_TEST_CODEX_WEB_ROUNDTRIP=1` to submit both transitions
  through the authenticated Conversation HTTP composer and read back both
  canonical answers there. The web return uses a short approval and verifies
  the previous exchange, checkpoint and current input at the Codex boundary.

All Matrix identities, user input and provider output are synthetic.

### Selecting a model for one owned topic

The private worker profile can set `topicModels` to up to eight exact
`{ topicId, model, effort }` entries. Select this release with the
`--topic-models-v1` worker argument. Gateway supplies the verified local
conversation ID as a string on new turns. The account, permissions, native
resume scope and profile defaults remain the same. Originals without a
Gateway topic ID use the normal profile. Remove an entry to restore its
default on the next turn. The owner can pass the local topic ID after
`--observe-runtime PROFILE` to read back the resolved Claude Code model.
A native session ID after the topic ID reads the account of the pool slot
pinned to that session. `--observe-failover PROFILE TOPIC SESSION` verifies
the pool broker's quota decision for that session. It reads `/usage` on each
chosen slot and records the reading. It tries at most seven slots until one
has room in both windows, then returns that reading with `slot` and
`decision` (schema, revision, action, target). It returns `{}` when no slot
qualifies. Both name the slot, never the account.

### Choosing the model and effort from the conversation

With the `--session-selection-v1` worker argument (alone or with
`--topic-models-v1`), Gateway sends the paired human's `/model` and
`/effort` (alias `/think`) choice as `selection: { model?, effort? }` on
each new turn of that topic. It overrides the profile and `topicModels` for
that turn only. The native session, its resume scope and its history are
unchanged, so the same conversation continues on the new model.
`/model default` and `/effort default` return to the profile's choice.
Efforts are `low`, `medium`, `high`, `xhigh` and `max`; `/think minimal`
maps to `low`. `--observe-models PROFILE` lists the harness's own model
catalog (`supportedModels()`) without submitting a prompt, and Gateway
accepts only models in that list. The completed outcome carries
`nativeModel`, the model the provider reported for the root reply, which
Gateway records per turn and shows in `/status` beside the next turn's
model and effort. A worker without the argument never receives a
selection, and `/model` then says the topic keeps its configured model.


### Temporary Fable selection

In a Claude topic that supports per-turn model selection, use
`/model fable <turns>` to select the account's reported Fable model for a finite
number of native turns. The topic's ordinary model and effort preferences
remain in place underneath it. Model-free goal commands and same-turn steers
do not use an additional turn. Gateway reserves one count at native submission,
returns it for a definitive refusal before work, and keeps the count spent
when submission could have occurred. A restart keeps the counter.

After the last turn the ordinary profile applies automatically to the next
turn. Use `/model return` to return sooner, or `/model keep` to cancel automatic
return during that activation and save Fable as the standing model. An explicit
ordinary model selection supersedes the activation. An explicit effort change
keeps its effect after the return. These controls do not change the account or
request a new native session. Existing profile selections are not migrated.


### Aggressive steering in the console

The resident console profile (`console-worker.py`) accepts
`"aggressiveSteer": "off" | "auto" | "on"` for typed text and
`"aggressiveSteerVoice": "off" | "auto" | "on" | "reactive"` for voice. A paired
human's correction is classified as stop, urgent or normal without a model, by
generic rules over the multilingual data file `steer_lexicon.json`. A stop becomes the explicit turn
interruption and starts the next turn. An urgent correction, and in `"on"` or
`"reactive"` any correction, may cut one running foreground Bash call that the
decider recognizes as a wait, an observation or a read without file output, so
it joins the same native turn. Writes and anything unrecognized keep running.
Decisions go only to the console's `steer-decisions.jsonl` and the Gateway log.
Both settings are off unless set. See the
[Gateway interaction contract](../../docs/interaction.md).


### Continuity after a change of harness

A topic moved to Claude from another harness carries the owner-staged seed as
`continuitySeed: {migrationId, sha256, text}` on its routed work turns until
one that carried it completes. The SDK, console and Code Mode workers check the
digest, the 32 KiB bound and the absence of worker markers, then place one
`[Gateway continuity block …]` before the exact original. The system prompt
and standing identity are unchanged. Acknowledgements, native goal commands
and console slash commands never carry it. See
[Moving Codex-by-default topics to Claude](../../docs/topic-harness-migration.md).

### Console MCP servers and identity rank

A console profile can add `"mcpServers"`: up to sixteen extra servers, by name,
in Claude's MCP form (stdio with an absolute `command`, `args` and `env`, or
`{"type": "http", "url": "https://…"}`). Names the console derives from its
own fields (`hmk`, `matrix_foundation`, `matrix_chat`, `matrix`, `gateway`)
are refused. `"strictMcpConfig": true` launches with `--strict-mcp-config`,
so only the selected servers load, whichever pool slot serves the turn.
An identity-first topic receives the standing identity followed by the
reviewed operational appendix for the installed CLI (`identity-first/`) as the
console's system prompt, with the session instructions appended, as the SDK
and Code Mode workers do. See
[Moving Codex-by-default topics to Claude](../../docs/topic-harness-migration.md#the-integrating-conversation).

### Topic status

`gateway-worker.mjs --observe-status PROFILE` reads one request
`{topicId, sessionId, workspace}` and reports the topic's selected mode
(`sdk`, `console` or `code_mode`), model, effort and Claude Code version.
It also reports the pool slot pinned to the session, the five-hour and weekly
windows the provider last reported for that slot, and the context used by the
latest main-chain reply in the native transcript. A console or Code Mode
console sets `console-statusline.py` as its Claude Code status line. Claude
Code passes it the account's `rate_limits`, which it keeps with the time seen
in the console's private `statusline.json`. The console's configuration
directory names its pool slot. `/status` shows a window seen more than five
minutes ago with its age, and drops it after its reset. A running console
records windows after its next launch with these settings. The read starts no Claude
session and submits nothing. It names a slot, never an account. Gateway renders
it as `/status` in the Codex layout. The SDK worker's `/usage` reading fills
the windows only when the topic uses that same account.

For a resident console it also reports `background`: the running background
agents and commands `console-background.py` reads from the console's native
transcript, at most ten with an overflow count, with redacted descriptions.
A stopped console, one that runs another native session, and work launched
before the console's current process started report none. See
[background work of a Claude console](../../docs/activity-indicator.md#background-work-of-a-claude-console).

### Console selection and shared workspaces

`~/.config/dm-claude-console/topics.json` maps the Gateway session ID (the
`topicId` Gateway sends with `--topic-models-v1`) to a console profile whose
`topicId` is the same ID; a Telegram topic ID never matches. A mismatched
profile refuses with `console_topic_mismatch`. A value of `false` keeps that
topic on the SDK worker.

A console runs in Code Mode unless its profile says `"codeMode": false`.
Claude fixes a session's tool mode when the session starts: a session that
began with ordinary tools (every SDK session, and consoles started without
Code Mode) keeps them when a Code Mode console resumes it, and Claude records
"Code Mode is on, but this session isn't using it". Only a new native session
starts in Code Mode.

A console work turn holds an exclusive lease on its workspace unless its
profile says `"workspaceLease": false`. While another topic's console works in
the same checkout, a human original is committed and waits for the workspace
instead of being refused; other routed work waits up to 100 seconds and then
returns `console_workspace_busy` (`not_submitted`). A topic alone in its
checkout never waits.

### Default console for new Claude topics

When the owner profile names a console template,

```json
"consoleDefault": { "template": "/home/owner/.config/dm-claude-console/default-template.json" }
```

a Claude topic that has no native session yet and no `topics.json` entry
starts on the persistent console in Code Mode, whichever way it reached Claude
(a creation with `empty_profile` `claude`, an `interaction.targets` harness,
a topic opened after `interaction.new_topic_harness = "claude"` was selected,
or a migration whose console profile was not staged). On that first turn the
worker writes `default-<session ID>.json` beside `topics.json` (private, from
the template, with the turn's workspace and session ID, `codeMode` and
`workspaceLease` true unless the template sets them) and adds its key, so every
later turn resumes the same native session in the same console. The template
has every console profile field except `topicId` and usually `workspace`.
Its `forward` entry, if any, gets the topic's chat and thread from the Gateway
topic folder name (`<title>--<chat>-<thread>`); a workspace outside a topic
folder has no forwarder until the owner adds one.

A per-topic opt-out is an edit of that topic's profile (`"codeMode": false`)
or a `topics.json` value of `false` before the first turn (SDK worker). A
topic that already has a native session never changes worker by default;
moving it is an owner selection, and the session keeps its tool mode.

### Console hooks, MCP servers and Gateway rollouts

A resident console outlives Gateway rollouts, and Claude reads its settings and
`mcp.json` only when the console starts. Both therefore name the console's
stable link `<state>/adapter`, never a release directory. Every turn repoints
that link at the release serving the turn and rewrites both files, so hooks
follow the serving release at once and MCP servers do when Claude next starts
them. Old release directories are then free to remove.

The `gateway` MCP server is always configured. Its `controller.sock` exists
only while a Gateway turn that grants the controller is open in the console.
Native work that continues after the turn settles (background agents, task
notifications, goal check-ins) has no controller; a call then answers that no
turn holds the controller and that nothing was sent, rather than an
unconfirmed outcome.

### Handoffs

A routed handoff starts work in the receiving topic's first turn, through the
ordinary worker protocol, with its attribution in the packet. Gateway no longer
requests a preliminary acknowledgement turn. The workers still accept the
`handoffAcknowledgement` flag for compatibility; Gateway does not send it. See
the [Gateway interaction contract](../../docs/interaction.md).
