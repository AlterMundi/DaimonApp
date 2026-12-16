# Goose ACP foreground turn

The [Gateway harness capability inventory](gateway-coverage.md) tracks the
shared workflows, native features and qualification evidence across harnesses.

`runGooseTurn` is the native ACP client for the Goose candidate in
[Matrix #497](https://github.com/AlterMundi/daimon-matrix/issues/497).
It takes an explicit executable, working directory, isolated environment, MCP
server selection, exact tool names, one original and a Gateway journal
callback. The caller supplies the authenticated body and approved credential
selection before use. The ACP client shares Gateway's foreground owner route and existing journal.

Use an isolated Goose profile with each bundled extension disabled. Goose
v1.60.2 synthesizes undeclared defaults. Persist disabled entries using its
supported extension configuration, then read back the effective list. The
client refuses any enabled configured extension. It starts a fresh native
session and compares the complete unfiltered ACP tool list, including its
cardinality, with the selected names. It authorizes no ACP client file, terminal,
permission or other callbacks. The process disables automatic title generation
so session naming cannot trigger an extra provider request.

The callback receives Goose's native ID and must return true only after the
existing Gateway transaction retains that ID with the original and marks
provider exposure. A denied decision sends no prompt. A missing terminal reply,
unexpected session, oversized reply or interruption after exposure retains an
uncertain outcome. A terminal text consisting solely of an unframed local
provider tool call also remains uncertain, even if ACP reports end of turn.
When the ACP client reaches its deadline, it attempts
`session/cancel` and bounds process teardown. On Gateway shutdown the owning
worker group can end before that ACP request. Both paths retain the original
and its provider uncertainty. The caller owns the worker group and the
journal's original and return uniqueness.

Goose keeps cancelled text in the native transcript. Loading an existing
session is outside this entry point, which admits a new original into a fresh
session only. Gateway status or recovery must never call this entry point to
replay an uncertain original.

## Selecting Goose in Gateway

Stock Goose v1.60.2 includes `load_skill` in the model-facing catalog even
with all extensions disabled. Its ACP catalog omits that native operation.
Use the [pinned native skills patch](goose-v1.60.2-native-skills.patch) on
[Goose v1.60.2](https://github.com/aaif-goose/goose/tree/v1.60.2)
(commit `fb55b5a6d7f5b5df96c8f817f1cde6a81880d9f1`, [Apache-2.0](https://github.com/aaif-goose/goose/blob/v1.60.2/LICENSE)) and build
`cargo build --locked -p goose --bin goose-acp --no-default-features --features rustls-tls`.
Use the TLS-enabled build for external HTTPS providers such as DeepSeek.
The worker disables the native skills operation and slash commands in that
process. It requires the running ACP connection to report skills disabled
before creating a native session or authorizing provider exposure. Stock
builds lack that signal and refuse before dispatch. The joined provider and
DMK test also checks the actual inference catalog.

The private `interaction.goose_foreground` configuration uses the same
`transport` and `worker_command` shape as `interaction.claude_foreground`.
Select a Goose Matrix body, its authorized `/we` transport and the absolute
Node command invoking `adapters/acp/gateway-worker.mjs --profile PROFILE`.
The owner-private profile selects `binary`, `cwd`, `stateRoot`, `provider`
(`deepseek`, `openai` or `anthropic`), `model`, `providerKeyFile`,
`matrixStatusCommand` and the exact signed `body`. The worker uses at most
two Goose turns for the read and reply. Select an owner-only state directory
and a workspace suitable for the approved provider. The configured status command must
read the same authenticated body before submission and for each status tool
call. The MCP server returns only the verified binding fields.

### A topic in its own folder

The agy, Goose, Qwen and MiniMax profiles accept the optional
`topicWorkspaceRoot`, an absolute canonical path equal to Gateway's
`interaction.topic_workspace_root`. With it, the worker runs a topic in the
folder Gateway selected for it. That is the profile's `cwd` or one
owner-only folder directly under the root that holds Gateway's
`.daimon-topic` claim. Any other directory is refused before the native
session opens. Qwen also checks the selected folder for provider settings.
Without the field, the worker keeps its fixed `cwd`, and Gateway refuses to
create an empty topic for it. See "Creating a distinct work session" in
[docs/interaction.md](../../docs/interaction.md).

For an owner-managed local OpenAI-compatible endpoint, set `providerPort` in
the private profile. Goose uses only `127.0.0.1` on that port. After confirming
the effective catalog and body, the worker checks the listener before asking
Gateway to release the original. A closed listener is a known unsent turn.
The connection check sends no original or HTTP request.

For an explicitly approved memory read, set optional `selectedMemory` to
`command` (the absolute DMK reader command with its existing owner-local
`--binding` argument), `inputId` (the original event UUID), `pool`,
`recordUid`, `revision` and the configured DMK `bodyRef`. Only that original
can see the extra `dmk_read_selected` tool. Its empty input schema lets the
model read the selected record. The broker independently rechecks Matrix
identity and DMK binding, record identity and revision. It returns up to
8 KiB of complete original text and attribution. Unavailable, longer,
changed or incomplete records are refused. The reader exposes no search,
arbitrary selection or write through this profile.

Use `matrix goose run JSON` with the same owner-selected original shape as
Claude, and `matrix goose status EVENT_ID` for authoritative readback. A
repeated original returns the retained phase, engine and native identity even
if another harness is selected. Gateway authorizes, dispatches and settles the
return once through the existing journal. For software rollback, remove the
Goose configuration before selecting an older executable. Keep the same
journal and retain pending or uncertain work.

`matrix goose interrupt EVENT_ID` requests a stop of the selected current
worker. An already exposed original remains uncertain even when the worker
exits. The status command and restart readback preserve the same attempt.

Run the contract tests using Node 20:

```sh
node --test adapters/acp/*.test.mjs
```

For the real-binary contract set `GOOSE_TEST_ACP_BINARY` to a SHA-256-verified
v1.60.2 patched Linux `goose-acp` binary and run the same command in an isolated network
with only loopback enabled. The test starts its own synthetic HTTP endpoint and
uses no provider account. It covers catalog discovery, one response and
interruption after provider entry. Signed private Matrix exchange, approved DMK
and live Gateway acceptance require separate receiving evidence.

Set `DMK_TEST_SCRIPTS` to the installed DMK scripts directory and
`DMK_TEST_PYTHON` to its interpreter for the read contract. This creates a
disposable synthetic pool, which verifies the returned native record, the
other-record refusal, revision drift and byte-for-byte datastore preservation.

## Signed interop qualification

Set `PYTHONPATH` to the pinned Matrix checkout's `src` and repository root.
Run as the normal test user so the fixture's Unix peer credentials match.

```sh
python3 -B tests/foreground_signed_io.py goose \
  /absolute/gateway-executable /absolute/patched/goose-acp /absolute/dmk/scripts
```

Set `FOREGROUND_TEST_SIGNED_INTERRUPT=before` to test interruption before
provider exposure, or `=1` to interrupt after the fixture provider has
received the request. Both cases check the original across restart.

The fixture checks the exact provider-facing tool list, a read through the
real DMK reader, a signed same-thread reply observed by the sender and
restart without resubmission. It uses a disposable Matrix authority,
synthetic memory and a loopback model responder.

The Goose owner profile defaults to DeepSeek when it omits `provider`.
With that provider, omitting `model` selects `deepseek-flash`. Point
`providerKeyFile` to the existing private DeepSeek credential. The worker
uses the pinned client's OpenAI-compatible transport at the fixed
`https://api.deepseek.com` endpoint. The credential is loaded only into
that native process. Explicit alternative provider selections still apply.
A TLS-enabled worker completed an isolated turn with the official DeepSeek
endpoint and the selected model. The signed production topic is qualified
separately from provider connectivity.

## Handoffs on Goose

A routed handoff starts work in the receiving Goose topic's first turn with
its ordinary catalog. Gateway no longer requests the read-only acknowledgement
mode. The worker still accepts the `handoffAcknowledgement` flag for
compatibility, and `gateway-worker.test.mjs` keeps its real-binary case. The
Gateway fixture in `tests/handoff_direct_work_io.py` qualifies the direct
handoff across both conversation surfaces.

## Confirmed topic inputs across surfaces

The integrating Conversation also lists originals sent directly by the
paired human to a portable Telegram topic. A receipt from that same running
native session updates the original in place while the answer is pending.
The listing and exact original read use the same ownership checks.

With Telegram projection selected, an ordinary paired Conversation original
is mirrored to its topic after Gateway receives an exact native incorporation
receipt. It can appear while the turn is still running. A verified correction
uses the same publication path and may arrive later if its adapter verifies
incorporation through history. When a worker cannot report receipt separately,
Gateway can still mirror the original with the final exchange. A retained
early mirror suppresses the later copy, including when Telegram delivery is
uncertain. The assistant reply keeps its own publication and acknowledgment.

## Antigravity topic lifetime

Paired Antigravity topic turns have a bounded startup and owner-acceptance
handshake. Once Gateway durably accepts the selected native session, the
compatible worker and ACP client release their startup timers. Work can then
continue until the native turn finishes or the owner interrupts it. Private
finite profiles and older workers keep their existing deadlines. A closed
worker connection still cancels the child and an uncertain input is never
sent again automatically.

The opt-in `AGY_TEST_AUTHENTICATED_BINARY` journey in
`tests/creation_io.py` exercises the deployed shape with the real agy CLI
and selected account, an isolated Gateway and disposable Telegram traffic.
It verifies that a Telegram answer appears in the Conversation presentation,
then that a Conversation reply returns to the same Telegram topic and uses
the exact native session. It uses the ordinary projection settings and keeps
the real topic and its history outside the fixture.

## Home publisher in an Antigravity topic

Gateway names the topic in the agy start frame (`topicId`). When the owner
profile selects `homePublisher` (`command`, `base`, `grants`, as for
Claude) and `<grants>/<topicId>.json` holds a current grant, the worker adds
the `home_publisher` stdio MCP server to the native session and allows its
`read`, `publish` and `set-visibility` tools. Without a grant the session
opens exactly as before.

## Declined tools in an Antigravity topic

Antigravity defaults to sandboxed tools. An owner-selected topic profile can set
`nativeTools: "unrestricted"` to start its own agy process without `--sandbox`
and approve native tool requests without interaction. This mode puts the
owner's installed local executables on PATH after the system directories.
The worker exposes the active mode in its receiving instructions so tool
denials in retained history do not obscure present capability. The topic
retains its signed body and workspace selection. Other profiles keep their
system PATH and sandbox defaults.
The Gateway controller remains subject to its existing tool grant and receipt.

The sandboxed Antigravity pilot can ask for native tools outside the provided
catalog. A request for a tool in the current prompt is input acceptance, even
when the tool is declined before any assistant text. If the turn then closes
without a reply, Gateway retains the original and the uncertain work outcome.
The Telegram reply and Conversation status explain the missing reply without
claiming completion or resubmitting the original. A tool denial does not widen
the topic's workspace access.

## Quota refusals in an Antigravity topic

The installed agy release (1.5.22) tells its user `You have exhausted your
quota on this model.` when the selected model's quota is used up. The ACP
shape of that refusal has not been observed, so the worker classifies only a
`session/prompt` JSON-RPC error whose message (at most 2048 characters)
contains exactly that sentence. Such a refusal becomes a
`subscription_limited` outcome with `window: "provider_tier"`; it carries
`resets_at` only when the message names exactly one valid RFC 3339 UTC
instant (`…Z`). Work seen before the refusal is reported as
`workObserved: true`; otherwise work is not reported, never denied. Any other
prompt error, including a provider 429, stays an ordinary uncertain outcome.

A refusal of a prompt that carried no native activity at all (no session
update other than `available_commands_update` or `current_mode_update`, no
client request, no permission request, no reply text and no acceptance) is a
refusal before work: the worker reports `workObserved: false`,
`quotaResumeBound: true` and `steerSubmitted: []`. Any activity, including a
thought, leaves work unreported, never denied.

When the refusal names no reset, the worker reads the account's quota with
`agy usage --json` (model-free: no turn, no tokens). Qualified on agy 1.5.22:
`command.data.groups[]` lists each model group, naming its models in the
group description, with buckets (`5h`, `weekly`) that carry
`remaining_fraction` and `reset_time` (UTC). Exactly one group must name the
selected model (compared case-insensitively with punctuation as `-`, so
`gemini-4-neon` matches `Gemini 4 Neon`). The reset is the latest
`reset_time` among that group's exhausted buckets, and only when it is in the
future. An unused bucket reports `1970-01-01T00:00:00Z`; it is never
exhausted. Without a known reset nothing is bound.

Gateway accepts other agy refusals as it does Qwen's: the original is retained
as quota-limited and uncertain, and it is never replayed. A bound refusal before
work is rejected instead (nothing ran), and in a topic selected with
`[interaction] antigravity_quota_resume_topics` (a list of agy-routed work
topics, or `"all"`; never the integrating entry) it is continued once after
the reset, the same way as Muse: the recovery tick observes the pinned worker
profile with `gateway-worker.mjs --observe-capacity <profile>` (it runs
`agy usage --json` as the profile's account and reports allowance only when
every bucket of the model's group has some left), four times five minutes
apart, then hourly, at most 24 times within a day, and then admits one
attributed `quota_recovery` turn in the same native session that quotes the
refused original as history. A newer human original supersedes it. Uncertain
results are never replayed. The human receives the provider quota notice from
`dashboard/alert_lexicon.json` (`provider_quota_wait`, with `Antigravity` as
the provider). It promises the automatic continuation only for a bound refusal
in a selected topic; otherwise it asks the human to write again once
Antigravity is available.

### Google-account rotation

An agy owner profile may name an ordered list of Google accounts:
`"accounts": [{"name": "nicolas", "home": "/home/debian/.local/state/agy-rotation/nicolas/home"}, ...]`
(1 to 8 entries; `name` matches `[a-z0-9][a-z0-9_-]{0,39}`; `home` is
absolute, without `:`, and unique). Each `home` is one account's agy HOME
(its own `.gemini` token and session); their `.gemini/antigravity-cli`
conversation stores are symlinked to one shared store, so a native session id
resumes under any of them. Only the agy process's `HOME` follows the
account: `PATH` (`<profile.home>/.local/bin`), skills, MCP servers, the Home
publisher and every other path keep coming from `profile.home`, which is the
tools home and is never assumed to be any account. Without `accounts` the
worker behaves exactly as before (one HOME, no rotation state).

Target layout: `profile.home` (`/home/debian`) holds the tools and the
shared store only, with no account token; each account lives in its own
HOME under `~/.local/state/agy-rotation/<name>/home`.

Before a turn the worker selects the first account, in profile order, that is
not marked exhausted and whose `agy usage --json` (model-free, cached 60 s)
shows quota left in every bucket of the model's family (Claude and GPT models
share one group, every other model is Gemini; a `disabled` bucket counts as
0). An account whose usage cannot be read is used only when none shows quota.
When a `session/prompt` error is a quota or rate refusal (`RESOURCE_EXHAUSTED`,
429, or the quota sentence), the account is marked exhausted for that family
until its reset (from the refusal or from its usage; ten minutes when
unknown). If the prompt carried no native activity at all (no update, request,
acceptance or reply), the worker retries the same native session id with
`session/load` on the next account with quota, without a second
`prepare_submission`; otherwise the turn ends with that attempt's outcome and
the next turn selects another account. A retry that cannot reach its prompt
leaves the first refusal as the turn's outcome. When every account refused,
a bound refusal's `resets_at` is the earliest known reset among them.

State lives under `<profile.home>/.local/state/agy-rotation/gateway/`:
`state.json` (usage cache and exhaustion marks), `holders/` (store lock) and
`turns.jsonl` (one row per turn: Gateway input and session ids, the serving
account's name, each attempt's account, phase and bounded error text; never
tokens).

Store lock: one worker never runs two agy processes at once (a retry starts
after the previous process has exited). Across workers, Gateway already runs
turns of different topics concurrently (one queued turn at a time per topic),
so each turn holds `holders/<pid>-<ms>-<account>` while its agy process runs.
Workers may share one account; a worker that finds an earlier live holder of
another account joins that account when it has quota, otherwise waits up to
30 s for the store and then joins the holder's account (whose own quota
refusal then reaches the human as usual). Holders of dead processes are
removed. Model-free `agy usage` reads (selection and the capacity
observation) are not serialized.

`--observe-capacity` with `accounts` reads every account's usage in
parallel and reports `availableUntilMs` (one minute) with the best account's
`account` and `remaining` while any account has quota for the model's
family; otherwise `availableUntilMs: null` and `resetsAtMs`, the earliest
known reset among the exhausted accounts.

## Qwen Code candidate

`runQwenTurn` uses the shared ACP transport with the owner-selected Qwen Code
installation, workspace, environment, and exact native session ID. For an
existing ID it uses `session/load` and fails before submission if that load
fails. For a topic without a native binding it returns the new ID to the
journal callback, which must durably record exposure before prompt release.
The caller must validate the topic, account, body, workspace, and selected
provider before invoking the adapter.

Qwen Code 0.28.7 emits a roughly 636 KiB command-list notification. Only that
notification can use the Qwen-specific 768 KiB frame allowance. Ordinary
frames and assistant text use the shared limits. The adapter attempts ACP
cancellation after exposure and returns an uncertain outcome if the terminal
reply was not confirmed. It does not replay the original.

For a synthetic receiving test, set `QWEN_TEST_ACP_BINARY` to the pinned Qwen
Code 0.28.7 executable and run `node --test adapters/acp/qwen-turn.test.mjs`
using its compatible Node runtime. The test exercises a denied journal
decision, two prompts through the same native binding, a failed load, and an
interruption after provider exposure,
with only a loopback model endpoint and a disposable home. It disables
background memory, suggestions and provider retries in that test profile.

Use the subscription the owner selects. Alibaba's
[Qwen Code setup](https://www.alibabacloud.com/help/en/model-studio/qwen-code)
distinguishes Singapore Token Plan, Coding Plan and standard API credentials.
Qwen Code 0.28.7 completed one isolated ACP prompt through the Singapore Token
Plan using `qwen4-max`. This proof predates the topic worker. A signed
receiving body and live topic acceptance remain separate.

### Model Studio tools through Bailian

Bailian (`bailian-cli`, executable `bl`) is a tool for Qwen Code and other
harnesses. Install the pinned release in the receiving tools environment.
Select the existing Token Plan credential through the owner-local secret
binding and put it in `DASHSCOPE_API_KEY` only for the Bailian process.
Use an isolated profile with both `BAILIAN_BASE_URL` and
`DASHSCOPE_BASE_URL` set to
`https://token-plan.ap-southeast-1.maas.aliyuncs.com` for the Singapore plan.
In 2.14.0, the first variable alone did not appear as the selected base in
`bl auth status --output json`. Verify `authenticated`, `api_key.source`
and `api_key.base_url` without emitting the masked key. Keep credentials
out of the tool arguments, repository, project environment and transcript.

Receiving qualification with Bailian 2.14.0 confirmed one bounded real
`text chat` response from `qwen4-max` using the selected subscription key
and endpoint. A local auth-status response only checks configuration.
Each additional capability has its own model and plan eligibility.
Model Studio account operations may require separate console or OpenAPI
authentication, as documented in the
[Bailian installation guide](https://docs.modelstudio.console.alibabacloud.com/en/model-studio/cli/installation).

### Qwen Code topics through Gateway

The [Token Plan quota patch](qwen-v0.28.7-token-plan-quota.patch) applies to
[Qwen Code v0.28.7](https://github.com/QwenLM/qwen-code/tree/v0.28.7), commit
`3a9baf531a8e54793de635dc3ab0e21a51c3542f`. It gives the dedicated Singapore
Token Plan endpoint a typed ACP quota receipt for its documented
HTTP 429 `insufficient_quota` response. The provider-qualified refusal exits
native retry with its typed receipt intact. Ordinary rate limiting keeps its
existing response and retry policy. The adapter preserves a reset from the
provider's recognized UTC message when its date falls inside the stated
window. Missing or ambiguous reset times stay unknown. Provider selection and
credentials are unchanged. Qualify a rebuilt artifact on the chosen account
lane before selecting it.

Set `harness = "qwen"` for the selected existing topic and configure
`[interaction.qwen_foreground]` with `interaction_direct = true` and the
selected Qwen body's authenticated Matrix transport. Set `worker_command`
to the absolute Node binary and
`adapters/acp/qwen-gateway-worker.mjs --profile PROFILE`. The private worker
profile contains `body`, `binary`, `cwd`, `stateRoot`, `model`,
`providerKeyFile`, `matrixStatusCommand` and `bodyGuidanceFile`. The
status reader must match the signed body, incarnation and manifest before
the worker opens Qwen or reads its provider key. The owner-private guidance
file supplies a separate ACP content block before the retained original.
Select the same workspace in the topic and the profile, or name the topic
workspace root (see "A topic in its own folder").
Use an owner-private persistent state directory and the trusted pilot workspace.
The worker uses the Singapore Token Plan endpoint and a dedicated Qwen home.
Keep the key in the existing credential binding. The pilot refuses user or
workspace Qwen settings and applicable dotenv files before reading the
credential. It pins both system settings layers to the shipped pilot settings,
which disable background model calls and provider retries. After opening or restoring the
session, the worker verifies the effective runtime model reported through ACP.

Gateway loads the most recent retained Qwen session within the same topic,
generation and signed incarnation. It checks the workspace and records the
ACP session before releasing the original. For a new conversation it supplies
the exact fresh UUID and requires Qwen to return it. A failed load leaves the original
unsubmitted and preserves the selected binding. The worker covers bounded
text turns. Its signed read-only MCP catalog includes `daimon_status`.
Optional private profile fields `sharedSkillsDirectory` and `sharedMemory`
add `shared_skill` and `dmk_recall` using the same catalog as MiniMax.
Qwen uses its explicit CLI MCP configuration and checks the native MCP
inventory before the Gateway journal releases an original. The CLI allowlist
covers only the selected Matrix catalog. Every call still goes through its
body verification and, for coordination, the controller's native receipt
and exact turn authorization.
The paired Qwen worker can use the native
[tool-boundary drain](https://github.com/QwenLM/qwen-code/blob/v0.28.7/docs/design/2026-10-08-send-mid-turn-messages-now.md)
for ordinary text corrections. It gives the original an exact Gateway ID
before returning it at Qwen's next drain point. The worker records the
correction as incorporated only if the selected session's native history
emits its exact user message after the turn. Gateway associates that
correction with the same native turn and publishes the verified input.
A correction the worker never handed to Qwen can run next. An exposed
correction with no matching history receipt stays uncertain and is not
submitted again automatically. The pinned real CLI test exercises the
tool boundary with a loopback provider and checks the readback without
additional inference. Attachments and native goals remain separate.

The pinned Qwen worker keeps a bare plan mode for a `handoffAcknowledgement`
request, which Gateway no longer sends. A routed handoff starts work in the
topic's first turn with the configured tools.

When selecting a Qwen adapter package, use the worker entry with
`--check-profile PROFILE` as the launcher preflight. It checks the private
state and selected provider settings, guidance, executable, and signed
body without starting an ACP worker or sending a model request.

The Qwen and MiniMax topic workers negotiate targeted interruption with
Gateway. The interrupt applies to the already selected native ACP session.
Gateway records cancellation only after that prompt returns `cancelled`.
If the connection closes before the matching receipt, the ordinary
unconfirmed outcome holds and the original is never submitted again
automatically. A later original can resume the same native history.

Paired Qwen and MiniMax topic turns keep bounded startup and submission
handshakes. Once the Gateway journal commits the selected native session,
the worker and Gateway release the startup timers. The foreground turn
continues until native completion, targeted interruption or a lost
connection. Finite private adapter uses keep their existing deadline.

Paired originals and their authorized handoffs can use the same
`interaction_controller` tool as the other portable topics. The bounded
workers bridge a tool call only after the native ACP stream identifies the
controller, its exact arguments and the active session. A local MCP call
without a matching native update grants no action. The native request and
the model-tool update can arrive on separate pipes. The bridge consumes each
matching receipt once. Gateway retains the canonical return and checks the
requesting native session, workspace, body incarnation and topic generation
before delivering it. A selected return never starts a replacement session.

## MiniMax Code

`runMiniMaxTurn` uses the shared ACP transport with the pinned MiniMax Code
0.8.0 `mcode acp` server. It accepts the owner-selected environment and
uses the CLI's `--append-system-prompt-file` for receiving guidance. A bound
native session must load successfully before the adapter calls the journal
callback. A negative journal decision withholds the original.

Set `MINIMAX_TEST_ACP_BINARY` to the pinned executable then run
`node --test adapters/acp/minimax-turn.test.mjs` on its compatible Node
runtime. The test configures a disposable loopback provider and verifies
both refusal paths and native context after reopening ACP. The provider
request contains the guidance and both originals after the reopen.

The opt-in `MINIMAX_TEST_GLOBAL_GATEWAY_CONFIG` journey in
`tests/creation_io.py` takes the selected Global Token Plan worker from a
Gateway configuration. It uses the same OAuth account with a disposable
workspace and synthetic Telegram, Matrix status and peer. It checks native
resume and replies published across Telegram and Conversation, then one
scoped handoff and its canonical result on the same MiniMax session. This
is separate from using the newly enrolled live topic.

The owner-selected Global Token Plan account completed a real ACP turn on
ITACA. For a topic, set `harness = "minimax"` and configure
`[interaction.minimax_foreground]` with `interaction_direct = true`, the
signed receiving body's Matrix transport and the absolute Node command for
`adapters/acp/minimax-gateway-worker.mjs --profile PROFILE`. The private
profile selects `body`, `binary`, `cwd`, `stateRoot`, `bodyGuidanceFile`
and `matrixStatusCommand`. The worker checks the signed body and selected
OAuth account before opening the native topic. Its read-only MCP catalog
provides `daimon_status`. The optional private profile fields
`sharedSkillsDirectory` and `sharedMemory` add `shared_skill` and
`dmk_recall`, respectively. The pinned CLI fixture verifies that this catalog
reaches the provider. Live signed topic delivery remains separate from the
provider qualification.

The pinned MiniMax worker uses `mcode/session/steer` while the original ACP
prompt is active. It supplies the retained Gateway input ID as MiniMax's
idempotency key and marks the exact input in the text. Gateway records
incorporation after the same session's history confirms that user message.
An exact native refusal that guarantees nothing was queued allows ordinary
next-turn admission. A lost response without history evidence leaves the
correction uncertain. The isolated pinned CLI test verifies the real
correction path and separate native assistant messages in the final
projection. Native queue and goal commands remain separate.

The native `mcode/session/goal/{get,create,patch,clear}` methods verified an
exact lifecycle on 0.8.0. The paused state, goal ID and selected token budget
survived loading the same session in a fresh process. The run then resumed,
completed and cleared that synthetic goal without a model request. The
readback includes provider request, token, turn and time accounting. The
Gateway commands and their concurrent-writer checks still need qualification.
