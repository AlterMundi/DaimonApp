# Gateway harness capability inventory

This is the maintained inventory for harness compatibility in Daimon. Its scope
is the union of capabilities across the supported and candidate harnesses.
The original Telecodex integration provides the Codex baseline. Other harnesses
add features to the inventory when those features appear in upstream releases
or in observed native behavior.

Use ACP when the exact adapter preserves the native operation and its
semantics. Otherwise retain a supported native protocol, CLI operation or
explicit entry point into the native session. A connector can expose different
operations over different transports. Gateway still owns one logical topic,
one dispatch decision for an original and one journal of receipts. A native
entry point is only available when it can use the correct account and session
without creating a competing writer. If a provider exposes a feature only in
its own app, record the limitation and the useful native access separately
from Daimon surface support.

Treat a missing feature as a gap in the selected Gateway route, the adapter or
the harness protocol only after checking where it diverges. Keep advertised,
fixture-qualified and live evidence distinct. Record the harness and adapter
versions, operation, receiving surface and evidence when updating a row.
Keep the already working path until its replacement demonstrates the same
behavior, including recovery after lost acknowledgements.

## Current receiving status

A signed receiving body, a provider turn outside
Gateway, an isolated cross-surface fixture and a live cross-surface topic
each establish different stages of readiness.

### Stability parity with Claude and Codex (2026-12-07)

The stability work for Claude and Codex (#1368, #1370, #1371, #1374, #1376)
was checked against the Antigravity (agy over ACP) and Muse (MSP) adapters.
Rows are read from code. "Gateway" means the shared path that serves every
harness. Live evidence is listed separately.

| Capability | Antigravity | Muse |
|---|---|---|
| Native acceptance receipt | yes (`input_accepted` at first work) | yes, since #1380 (first native item other than the user message; never on a refusal before work) |
| Silence supervisor and failure circuit | yes (Gateway: original rows and settled routed turns) | yes (Gateway) |
| Per-original delivery truth | yes (Gateway) | yes (Gateway). An original whose MSP command is journaled is never resent automatically. |
| Collector reattach after a lost turn | Resident broker reattach across Gateway restarts. The #1371 console reattach does not apply: the native turn runs inside the worker and ends with it. `session/load` replays the final text without a message ID or turn terminal, so it cannot tell a finished turn from a running one. Fallback: the original stays uncertain with its status. | Resident broker reattach. The native turn runs inside the worker's `muse serve` host and ends with it. Fallback as for Antigravity. |
| Quota classification | yes, since #1381 (only agy's exact quota sentence). A refusal of a prompt with no native activity at all is a refusal before work; any other stays uncertain, never replayed. | yes (#1360, bound to the run's durable log) |
| Continuation after the reset | Yes, for a refusal before work in a topic selected with `antigravity_quota_resume_topics`. The reset comes from the refusal or from `agy usage --json` (model-free; qualified on agy 1.5.22), and the same read is the capacity observation. Otherwise the provider quota notice asks the human to write again. | yes (#1360) |
| Lean resume | not offered | yes (#1360) |
| Humans before returns; yield with continuation | yes (Gateway writer; agy has the controller) | Writer ordering: yes. Muse has no outbound controller, so it cannot delegate or yield. |
| Later original into the running turn | No. agy 1.5.22 declares no steer over ACP. A second `session/prompt` returns the first one at once with `end_turn` and no text, so it is not used. Fallback: the busy status ("Guardé tu mensaje …") and the next turn. | yes, since #1380 (MSP `turn/steer` with `expectedTurnId`; Muse's accepted answer is the receipt) |
| Standing identity | Attested at session open (`systemPrompt.append`). No native readback. | Durable readback per run |
| Home publisher | yes, since #1380 (topic in the start frame; MCP server while the grant is current) | Yes, since #1380, as a host setting (`-c mcpServers.home_publisher`). Muse refuses per-session MCP. |
| Workspace per topic | yes | yes |

Live evidence: gateway-2026.12.07.12 serves #1380. On ITACA no Gateway-routed
harness has a Home publisher selection (no `[codex] home_publisher`, no
`homePublisher` in the agy or Muse worker profile), so that row is inactive
there until the owner enrolls grants. One Claude console topic carries an
owner-enrolled grant in its own console profile; it applies when that console's
native process next starts.

### Turn continuity and scheduled handoffs

Updated on 2026-11-30. The installed Claude, Codex, Antigravity, Muse, Qwen
and MiniMax workers each kept a live turn in one disposable stack across
Gateway upgrade, rollback and re-upgrade. Each original produced one retained
result. TeleDaimon, Activity and Alerts remained healthy, and Claude showed
its draft before the final result. The combined production acceptance is open.
[Qualification evidence](https://github.com/AlterMundi/DaimonApp/issues/1199#issuecomment-7291772492)

- Codex startup collection is merged for already-bound turns. It uses the
  existing external App Server and keeps Nexus on its dedicated recovery path.
  [Codex startup recovery](https://github.com/AlterMundi/DaimonApp/pull/1226)
- The portable collector fix covers known-unsent originals and committed turns
  whose source admission retired. Production selection awaits independent
  technical review and integration.
  [Portable collector recovery](https://github.com/AlterMundi/DaimonApp/pull/1222)
- Claude model and effort selection are merged as a per-topic, per-turn
  facility. Provider model readback remains the live verification boundary.
  [Claude model and effort](https://github.com/AlterMundi/DaimonApp/pull/1213)
- Gateway supports timed and dependent handoffs. The expiry regression checks
  that a request which expires while Gateway is stopped returns exactly once
  to its caller and never starts at the destination.
  [Expiry qualification](https://github.com/AlterMundi/DaimonApp/pull/1229)

| Selected provider | Capacity evidence for explicit holds | Remaining acceptance |
| --- | --- | --- |
| Codex and Claude | Existing structured App Server and subscription reads. | Qualify the release decision on each selected account. |
| Muse | Installed native usage and exact history were qualified in an isolated restart after a confirmed refusal before work. | Integrate and verify the selected package, including accounts with missing usage data. [Muse recovery](https://github.com/AlterMundi/DaimonApp/pull/1228) |
| Antigravity | The selected 1.5.20 Gemini route returned both windows without starting a turn. Tests cover failed refreshes that redraw cached windows and one delayed handoff through restart. | Integrate and verify a production capacity hold. [Antigravity capacity](https://github.com/AlterMundi/DaimonApp/pull/1231) |
| Qwen | The selected Singapore Token Plan route retains typed provider quota failures. | Verify a model-free quota observation tied to the same inference plan. [Qwen quota](https://github.com/AlterMundi/DaimonApp/pull/1219) |
| MiniMax | The isolated Gateway held an original through restart and returned one result when its test account reported capacity. Stock MiniMax 0.8.0 lacks the structured account RPC. | Obtain the observation through a maintained native release and verify the selected OAuth profile. [MiniMax capacity](https://github.com/AlterMundi/DaimonApp/pull/1230) |

### Topic-level receiving evidence

Observations recorded on 2026-11-29.

| Harness | Observed receiving state | Next live acceptance |
| --- | --- | --- |
| Codex | Primary App Server route. The paired human's four Telegram steers reached one private Codex turn and its final was retained. Direct replies in separate turns reached Telegram. | Confirm one separate human reply from a private turn in the live topic. [DaimonApp #1185](https://github.com/AlterMundi/DaimonApp/pull/1185) |
| Claude Code | Agent SDK route. Char Design switched to Opus 5.5 medium on the same native session. A direct Telegram `/goal` activated the native goal on that session. The Gateway empty-topic route now also supports a paired subscription worker. The disposable creation fixture covers zero-work creation and later Claude dispatch. Rollout and first live creation are separate. | Conditional goal controls by the session itself, paused-state and quota recovery, and interactive Code Mode. |
| Antigravity | The designated topic uses native Antigravity through ACP. Live Telegram turns and an attributed delegation return used the same native session. A retained Conversation original and two Telegram originals each match an exact user step in that native session. Their Gateway outcomes remain unconfirmed. | Verify a fresh Conversation answer and its Telegram projection. The retained native user steps establish input receipt only. |
| Muse Code | The signed body and native MSP topic completed direct turns. Gateway admitted its first live attributed request, which did not reach a native turn. The selected CLI subsequently reported `server_sent_no_usage` on the old preflight while the selected MSP process reported `accountLogin`. | Retry the exact retained request after the receiving fix and verify native admission and return. Visible reports, outbound coordination and steering remain separate capabilities. |
| Goose | The native ACP worker passed local-provider resume, interruption and read-only acknowledgement fixtures. The TLS-enabled worker also completed an isolated turn through the official DeepSeek endpoint using `deepseek-flash`. | Observe a signed production topic from both clients, then delegated work and its return. |
| Qwen Code | The signed body is active. The Gateway Qwen worker and read-only catalog are deployed. The real Qwen CLI with a loopback provider passed exact native resume and tool inventory checks. The designated topic was created and verified in Telegram and Conversation before its first native turn. The selected Singapore Token Plan credential returned the configured model in its catalog and completed native model requests. [Worker](https://github.com/AlterMundi/DaimonApp/pull/1165) · [Catalog](https://github.com/AlterMundi/DaimonApp/pull/1167) | Verify Gateway's final turn receipt and the same history across both surfaces. A native model response followed by an unapproved local file read can terminate the tool batch before a final answer. |
| MiniMax Code | The signed body and Gateway worker are available. A standalone Global Token Plan run completed. The designated topic was created and verified in Telegram and Conversation before its first native turn. [Worker](https://github.com/AlterMundi/DaimonApp/pull/1165) | Verify the live OAuth route and the same history across both surfaces. The [native steer probe](README.md#minimax-code) qualifies admission and model uptake in isolation. Gateway steering and lost-ack recovery remain open. The [native goal probe](README.md#minimax-code) verifies controls, accounting fields and paused-state persistence without model calls. |

The [handoff acknowledgement](https://github.com/AlterMundi/DaimonApp/pull/1252)
turn is retired. A routed handoff now starts work in the receiving topic's
first turn, with the same attribution and receipts in DaimonApp and Telegram.
The read-only and ack rows above record earlier qualification history.

The [empty-topic creation change](https://github.com/AlterMundi/DaimonApp/pull/1169)
qualifies Qwen and MiniMax through the owning Gateway path with an isolated
provider. The [deployed retained-original path](https://github.com/AlterMundi/DaimonApp/pull/1172)
created the two live topics from their distinct owner originals. Gateway
verified one topic per backend with zero native turns at creation.

Any integrating conversation, Codex or Claude, can now create an empty topic
of every harness this host configures (#1255). Each created topic starts in its
own folder under the permanent root. agy, Goose, Qwen and MiniMax join only
when their profile names that root as `topicWorkspaceRoot` ([A topic in its
own folder](README.md#a-topic-in-its-own-folder)). Fixture-qualified: a Claude-served
general creating Codex, Claude and Antigravity topics, and the agy and MiniMax
workers running in the claimed folder. Live creation on a served host remains
unobserved.

The paired Qwen worker selects Qwen Code's native YOLO approval mode. The
loopback fixture verifies a native read outside the topic workspace and a signed
MCP call within the same turn, followed by an exact result and steer receipt.
The signed body, selected provider, workspace binding and Gateway controller
authorization still apply.

MiniMax can include the owner-managed `hostToolDirectory` in the worker
executable search path. The worker preserves its isolated token-plan account.
Workspace write policy and native subagent accounting require separate
qualification.

The current Qwen and MiniMax profiles each have a signed read-only catalog
with `daimon_status`, `shared_skill`, and `dmk_recall`. An authenticated
operator probe used all three against each body, including the installed
Gateway skill and the body's selected same-being DMK pools. These tool
reads used no model. Model-facing discovery and use from each live topic
remain to be confirmed.

## Harness-specific capabilities and native routes

These additions complement the workflow coverage below. A documented native
operation is a candidate to support, even when the current Gateway pilot is
limited to ordinary text. Features that only appear in a vendor interface
remain part of the inventory.

| Harness | Connector used or being qualified | Capabilities to preserve and next comparison |
| --- | --- | --- |
| Codex | Native App Server in use. Codex ACP is a candidate for equivalent operations. | Keep exact-turn steering, native goals and accounting, quota windows, questions and approvals, side chats, review, thread fork, worktrees and native MCP/tool inventory. Compare ACP against the existing authenticated App Server route by operation. [App Server](https://developers.openai.com/blog/codex-as-a-platform) · [Native remote work](https://developers.openai.com/blog/mastering-codex-remote-for-engineering) · [Codex ACP](https://github.com/agentclientprotocol/codex-acp) |
| Claude Code | Native Agent SDK and OAuth in use. Claude ACP is a candidate for equivalent operations. | Preserve the interactive terminal entry point for experimental Code Mode. Verify whether any selected ACP version can enable it and keep its permission, tool and output semantics. Keep native goal and quota operations, tool/skill discovery, plugins, hooks and subagent controls in the inventory. Agent SDK availability, terminal availability and Daimon projection require separate checks. [Code Mode](https://code.claude.com/docs/en/code-mode) · [Claude ACP](https://github.com/agentclientprotocol/claude-agent-acp) |
| Antigravity | The installed CLI serves topic sessions through `agy acp`. | Verified text, model/effort and exact session load. The installed handshake advertises images, embedded context and session resume. Google also documents in-turn prompting over ACP. Qualify these on Gateway before reaching for another connector. Inventory native workspace edits, shell, plans, plugins, side questions, projects, remote-agent and structured headless output. Compare the terminal and headless interfaces where ACP lacks a faithful operation. [ACP](https://antigravity.google/docs/cli/acp) · [Release history](https://antigravity.google/docs/changelog) · [Headless](https://antigravity.google/docs/cli/headless/) |
| Goose | Native `goose acp` in the Rust pilot. | Preserve recipes, extension management, session inspection, configured models and the native scheduler controls. Goose also offers a scheduler-enabled ACP mode. Check the existing contract before introducing a native connector. Native schedule execution belongs to Goose when explicitly selected. [Goose ACP](https://github.com/aaif-goose/goose/blob/main/documentation/docs/gdk/acp/index.md) · [Goose CLI](https://github.com/aaif-goose/goose/blob/main/documentation/docs/guides/goose-cli-commands.md) |
| Qwen Code | Native `qwen --acp` tested in isolation. | Compare the direct CLI/SDK for structured output, tool discovery and plan controls. Evaluate `qwen serve` where HTTP event and workspace lifecycles help. Its agent execution itself goes through Qwen's ACP bridge, so the daemon alone does not close an ACP adapter gap. Preserve the selected Singapore Token Plan route. [Qwen architecture](https://qwenlm.github.io/qwen-code-docs/en/developers/architecture/) · [TypeScript SDK](https://qwenlm.github.io/qwen-code-docs/en/developers/sdk-typescript/) |
| MiniMax Code | ACP fixture and exact native resume are recorded. Subscription-backed pilot remains open. | The CLI and SDK offer `mcode exec` for direct stream and resume comparison. Inventory terminal tools and skills separately from desktop-only features. Verify the selected payer and explain extra observed provider calls before adoption. [MiniMax Code source and connectors](https://github.com/MiniMax-AI/minimax-code) |
| Muse Code | Native MSP is the first candidate; Muse ACP remains experimental. | Preserve stable command IDs, resume/replay, steering and interruption, approvals, model selection, native goals and lifecycle events. The local echo test proves a prompt round trip. ITACA follows official Canary. The selected account has an earlier completed interactive turn, while real MSP inference and topic binding remain unverified. [MSP](https://meta-models.github.io/muse-code-sdk/1.4/guides/msp-wire/) · [Muse ACP](https://meta-models.github.io/muse-code-sdk/1.4/guides/editors-acp/) |

## Selecting a harness for a new topic

A topic record retains the selected harness, account, workspace and native
session. An explicitly chosen harness takes precedence. As a future owner
workflow, the integrating conversation can recommend or select an eligible
harness at topic creation using this inventory and the receiving body's actual
configuration. Base the recommendation on the work's required capabilities and
known availability. Ask the human when two reasonable choices involve a material
tradeoff, or when choosing would change the account, billing or privacy terms.
Retain the reason so the choice can be revised. Rebinding a live topic uses its
continuity contract and keeps the old native history available. This selection
workflow is a roadmap item.

## ACP fit for the incumbent native operations

The following comparison scores the operation families used by Codex and
Claude native routes at `3b2405a5`, one equally weighted row per family and
per harness. Request volume and receiving acceptance require separate
measurement. Gateway work without a harness RPC is outside this count.

| Operation family | Codex | Claude Code | ACP path or native requirement |
| --- | --- | --- | --- |
| Initialize and negotiate capabilities | Baseline | Baseline | `initialize`; verify the selected adapter and runtime. |
| Create a native session in a selected workspace | Baseline | Baseline | `session/new` with cwd. Verify that the receipt names the selected workspace. |
| Resume the selected native session | Baseline | Baseline | v1 `session/load` when advertised, v2 `session/resume`. Qualify existing IDs and history. |
| Submit ordinary text | Baseline | Baseline | `session/prompt`; check admission and terminal outcome independently. |
| Submit images | Baseline | Baseline | Negotiated image content. Gateway retains bytes and attribution. |
| Receive streamed output and completion | Baseline | Baseline | Session updates and prompt lifecycle. Verify terminal stop reason and canonical reply. |
| Cancel foreground work | Baseline | Baseline | `session/cancel`; verify exact session, late events and interruption outcome. |
| Project tool events and resolve user interaction | Baseline | Baseline | Tool updates, permission requests and negotiated elicitation. Qualify the native question and approval cases. |
| Discover and choose model and effort | Baseline | Baseline | Negotiated session config options. Check available values and selected-model readback. |
| Supply selected MCP servers | Baseline | Baseline | Session setup. Listing supplied servers and attesting the effective tool inventory are separate operations. |
| Authenticate and verify the selected payer | Conditional | Conditional | Adapter authentication surfaces exist. Qualify selected OAuth, payer and account continuity end to end. |
| Steer an active turn with an incorporation receipt | Conditional | Conditional | `_session/steering` is an extension with version-specific behavior. The v2 proposal and adapter implementations need separate qualification. |
| Reconcile admission after disconnect from exact native evidence | Native | Native | v2 message IDs, replay and idempotency cover parts of this. Verify the same original across actor restart and distinguish queued, inserted, terminal and uncertain. |
| Control and reconcile native goals | Native | Native | Existing goal extensions cover part of the workflow. Keep native controls for exact goal identity, observed state and applicable conditional updates and accounting. |
| Read provider quota windows and resets | Native | Native | Codex App Server limits and Claude account `/usage` readback have provider-specific semantics. |
| Verify the effective tool and skill inventory before model exposure | Native | Native | The configured MCP list does not attest the effective inventory. Also qualify changed skills during native resume. |
| Admit a bounded idle provider attempt and reconcile its accounting | Native | — | The receiving Codex contract reserves the attempt before provider dispatch and retains the native result. |
| Fork and name an existing native session | Conditional | — | Both are adapter capabilities on the Codex ACP route. Qualify source lineage and native name readback on Gateway's selected version. |

**Baseline candidates** account for 10/18 Codex families (56%) and 10/16
Claude families (63%). Including conditional candidates gives 13/18 (72%)
and 12/16 (75%). These figures describe documented protocol fit and do not
qualify any existing production native route for replacement. In particular,
session resume and attachment support depend on negotiated capabilities and
the exact adapter build. Code Mode is an optional interactive Claude Code
capability with no current Gateway operation and is outside the denominator.

Source locations for the native inventory include
[`src/codex.rs`](../../src/codex.rs),
[`src/app/foreground.rs`](../../src/app/foreground.rs),
[`adapters/claude/turn.mjs`](../claude/turn.mjs) and
[`adapters/claude/gateway-worker.mjs`](../claude/gateway-worker.mjs).
Compare [ACP v1](https://agentclientprotocol.com/protocol/v1/overview),
[ACP v2 Preview](https://agentclientprotocol.com/protocol/v2/overview),
[the Codex adapter](https://github.com/agentclientprotocol/codex-acp),
[the Claude adapter](https://github.com/agentclientprotocol/claude-agent-acp)
and [Claude Code Mode](https://code.claude.com/docs/en/code-mode).

## Qualifying a replacement

Run the same Gateway acceptance scenario on the native and candidate routes
with a disposable identity, isolated session and fixed synthetic original.
Check the exact logical topic and native session at admission, incorporation,
terminal result and restart. Compare the negotiated transport, adapter version
and provider selection. A known rejection may take the selected supported
route. After uncertain exposure, the existing journal reconciles the original
before any further dispatch. Carry the original and all receipts through
connector selection and keep one scheduler and canonical journal.

Use minimal reproducible traces upstream. For a protocol gap, contribute the
cross-adapter fixture to the ACP project. For an adapter or harness gap, take
the failing contract to the owning adapter or lab. The first protocol candidate
is [ACP RFD #1261](https://github.com/agentclientprotocol/agent-client-protocol/pull/1261):
send a mid-turn correction, lose its insertion acknowledgement, reconnect,
and verify one attributed correction on the same session. The
[Agentic AI Foundation](https://aaif.io/projects) is a related venue for
shared work on Goose, MCP and Agent Skills.

## Subscription and provider quota recovery

Quota recovery is part of the baseline for every supported harness. Separate
the account lane, current usage telemetry, a verified quota refusal, and
recovery. Missing telemetry is not a quota refusal. A short rate limit or
overload needs a different policy from exhausted subscription allowance.

The receiving adapter must retain the selected account, logical topic,
generation and exact native session. Arm one continuation only from a
verified reset or an authorized non-generative capacity check. Uncertain
execution stays in reconciliation. Preserve paused goals and later controls,
deduplicate notices, and prove across restart that the continuation enters
the same session exactly once. Test reset unknown, accepted work before the
limit, a repeated limit, a changed account, and explicit pause before reset.

| Harness | Recovery evidence and next test |
| --- | --- |
| Codex | The existing native overload recovery and quota readback are separate. Qualify subscription-window return on the exact native goal. |
| Claude Code | One-shot recovery and same-session guards are present for selected topics. Prove the automatic arm, reset, one notice and same-session continuation together. Qualify native goal pause and resume separately. |
| Antigravity | Native session load is qualified. Identify the structured provider refusal and the installed adapter's reset/readback evidence. |
| Goose | Observe the selected provider's quota signal through ACP or its native side channel and qualify resumed work on the same Goose session. |
| Qwen Code | Gateway can retain a typed subscription quota receipt from Qwen ACP 0.28.7, including reset when supplied. The selected Singapore Token Plan uses the OpenAI-compatible lane. Its installed ACP process reduces a provider 429 to a generic rate-limit error. The pinned native patch preserves the documented Token Plan quota response and kept normal throttling distinct in a disposable ACP test. A rebuilt receiving artifact and fresh capacity evidence on the selected lane still need qualification. [Qwen subscription contract](https://github.com/QwenLM/qwen-code/blob/main/docs/design/qwen-subscription.md) · [Token Plan FAQ](https://www.alibabacloud.com/help/en/model-studio/token-plan-faq) |
| MiniMax Code | Qualify Global Token Plan exhaustion, reset and resumed work with the original native goal/accounting. |
| Muse Code | MSP documents `usage/read` and `usage/changed`. The selected account may omit usage. Qualify an actual terminal quota refusal and independently observable reset before scheduling recovery. [Muse Code release notes](https://dev.meta.ai/docs/muse-code/changelog) |

## Upstream contribution map

Use the inventory as evidence for ecosystem work. When several harnesses offer
the same operation with observably similar semantics, compare their contracts
and take a minimal multi-harness trace to the relevant standards group. If the
standard can already express the operation and one connector loses it, send a
focused adapter fix. When several harnesses need the same host-side plumbing,
look for a reusable module with a stable boundary and publish its contract and
tests upstream or as a small open-source component. Features specific to one
harness remain accessible through that harness's supported surface and can
inform later proposals once another implementation needs them. Keep proprietary
provider internals and user data outside the evidence. Track external proposals
and releases from this inventory so adoption can be checked against the same
fixture.

Wiggle Stash researched these entry points on 2026-11-28.

| Audience | First contribution |
| --- | --- |
| ACP maintainers | Run the exact mid-turn correction and reconnect case against the ACP v2 prompt lifecycle. Bring one reproducible trace to the open prompt-delivery RFD. [Governance](https://agentclientprotocol.com/community/governance) · [RFD #1261](https://github.com/agentclientprotocol/agent-client-protocol/pull/1261) |
| Harness and adapter maintainers | For Codex and Claude, run the same correction over ACP and over the native harness interface. Report the boundary at which the exact original, turn, or incorporation evidence diverges. [Codex ACP](https://github.com/agentclientprotocol/codex-acp/issues) · [Claude ACP](https://github.com/agentclientprotocol/claude-agent-acp/issues) |
| AAIF and MCP groups | Present a synthetic trace that distinguishes transport receipt, model insertion, reconnect readback, and user-visible projection. Goose can supply another comparison. Bring a gap involving MCP tool events or transports to the relevant MCP group. [AAIF Observability and Traceability](https://github.com/aaif/wg-observability-and-traceability) · [MCP working groups](https://modelcontextprotocol.io/community/working-interest-groups) |

Zed and JetBrains share ACP's interim governance. Its [AAIF
application](https://github.com/aaif/project-proposals/issues/1) is a separate
record. Keep published traces synthetic and omit identities, account details
and private history.

## Stack parity inventory

This table retains earlier per-operation qualification evidence. The current
receiving section above records later deployment and topic state.

Snapshot for 2026-11-28. **Live** means a receiving route was observed with the
real account or signed peer. **Fixture** means a bounded test, with its
boundaries shown below. **Candidate** means code or an upstream interface is
present. **Open** means comparable evidence is missing. A status on one row
does not transfer to other rows or hosts.

| Stack workflow | Codex | Claude Code | Antigravity / Goose | Qwen / MiniMax |
| --- | --- | --- | --- | --- |
| Selected account, model, effort and payer | Live incumbent route | Live OAuth route. Exact quota windows and per-model selection also need their own readback | Antigravity SDK and Goose ACP use isolated provider profiles. Selected Antigravity model and effort must survive ACP reopen. The prepared Goose production provider selected the local `qwen3.5-portability` model. One isolated real-model turn used the pinned Goose binary, verified its exact MCP catalog, and returned the required marker on the committed native session. Its signed activation is pending | Qwen real Singapore Token Plan first turn, separate from Gateway pilot. MiniMax Global OAuth selected the Token Plan source and one real ACP prompt completed on ITACA |
| Signed embodiment and scopes | Live incumbent body | Live signed private Matrix exchange on its own body | Antigravity signed identity and separate live private evidence. Goose revision 13 installed stopped. Its exact admission receipt is absent. Current Claude and Antigravity signed status still reports the matching predecessor. Adoption and self-authenticated Goose readback remain open | Qwen topic pilot lacks observed live body admission. MiniMax open |
| Ordinary text from Telegram and Conversation | Live incumbent | Live topic plus isolated tests of the deployed binary. Fresh live general-to-topic handoff remains open | ITACA Antigravity topic is bound to agy 1.5.19 with Gemini 4 Neon medium. Two live Telegram originals and one inter-topic return have canonical results on the same native session. A later owner-reported Telegram identity reply was corroborated by Gateway's native incorporation and completion records. The same topic resumed its existing session, and the signed embodiment and incarnation in the journal match those shown in the reply. One live Conversation original and one Telegram original remain uncertain and were not replayed. Live Conversation acceptance remains open. Goose has paired synthetic-provider basic turns | Qwen joined topic pilot through both surfaces. MiniMax ACP prompt fixture only |
| Reply, thread selection and exact quoted original | Incumbent route and fixtures | Both quoted-reply fixtures passed | Open | Open |
| Images, files, voice and output artifacts | Active stack routes. Qualify each file type and voice variant separately | Image and captionless input passed on both surfaces. The joined fixture wrote files with the real Claude CLI, uploaded exact bytes to Telegram and served the paired Conversation download after exact native resume. ITACA selected receiving release `5c7c6faa` after the same fixture passed on its exact binary and adapter. The rollout preserved the journal, Telegram cursor, two in-flight Codex collectors and both native App Servers. A direct Telegram voice note also reached the same Claude session through the configured transcription route in the joined fixture. Receiving release `fc5e8dce` passed on its exact binary and was selected on ITACA with the voice-generation migration confirmed. The paired Conversation recording fixture also resumed the same Claude session, preserved the audio proof and returned the response to Conversation. The exact Gateway and dashboard candidate passed together and ITACA selected release `01600efb`, with fresh collector receipts for the existing Codex work. The exact receiving Gateway binary and Claude worker passed isolated attachment tests using the selected Claude Code CLI (2.1.325) and SDK for a paired Conversation image and PDF in one turn and a direct Telegram PDF, with original bytes and anchored replies. ITACA selected receiving release `3d8367e0` after its active Claude turn finished. The canonical journal and Telegram cursor were retained, three active Codex collectors were observed on their existing turns, and both native App Servers stayed up. The proposed album route also passed a joined test on the selected CLI and SDK with nine files from different Telegram polls, one native request, preserved captions, exact redelivery and a late member in the same session. A mixed-version rollback to the selected predecessor Gateway reused the same journal and passed exact redelivery plus a fresh Telegram original. ITACA selected receiving release `61c01d15` for both Gateway and TeleDaimon. The Gateway cutover preserved the journal and confirmed fresh collector receipts for three active Codex turns; the separate adapter switch preserved the verified bot identity, cursor and other service processes. A real human album acceptance remains open, as do live output-file, voice, and PDF acceptance | Open by input and output kind | Qwen CLI negotiates image and audio. Gateway pilot is text. MiniMax open |
| Early original, progress and final result in topic and general conversation | Incumbent route plus fixtures | Early handoff and final result qualified in joined fixture. Native result is visible across surfaces in live use. Fresh handoff in the selected build remains open | Basic paired answers only. Visibility timing and general attribution remain open | Qwen paired text receipt. Other projections open |
| Mid-turn steering with same native session and incorporation receipt | Native steer and receipt tests | Telegram and Conversation corrections entered one physical turn with one canonical result in the joined fixture. Native worker retained for current route | Open | Open |
| Targeted cancel and late events | Native route and tests | Telegram cancel, Conversation exact-reply recovery after interruption, and independent signed interruption fixtures. The installed SDK and CLI cancel a queued correction in loopback. The joined Gateway test confirms interruption and resumes the exact session with the queued quoted original. Production human acceptance remains open | Antigravity agy 1.5.19 returned the matching ACP cancellation receipt from a real sandboxed prompt on Gemini 4 Neon medium. The worker fixtures distinguish a matched receipt, a mismatched or absent receipt, and an interrupt before prompt submission. The joined real-CLI fixture confirmed the Telegram interrupt, no partial publication or duplicate work, and exact-session continuation. On its joined Gateway topic, pinned Goose confirmed a Telegram interrupt and resumed the same native session with a loopback provider. ITACA selected the qualified Gateway release with Antigravity interruption enabled and preserved its journal, cursor and running native collectors. Live human interruption remains unobserved. Goose interruption is included in the selected binary, but a production Goose topic remains unconfigured. Both private profiles also interrupted around exposure with isolated signed fixtures | Qwen real CLI ACP cancel against loopback. MiniMax open |
| Goal creation, monitoring, pause/resume/clear and accounting | Native lifecycle including conditional controls | Conversation goal creation, native completion, inspect and clear passed in isolated fixtures. After an unsuccessful goal turn, the retained goal stayed inspectable and clearable on the same native session. The selected Claude Code runtime has no supported pause or resume command. Both surfaces now have a source-qualified retained refusal and a status explanation, with zero provider exposure and native goal readback kept intact. The exact ITACA receiving binary passed the Telegram and Conversation tests with the selected Claude CLI/SDK. ITACA selected Gateway and the Conversation package at receiving release `8e11ad28` after the active Claude turn ended. Both native App Servers stayed up, the three active Codex collectors reattached to their same native turns, and the Telegram cursor stayed fixed. Fresh human exercise of the unsupported controls remains unobserved. Cross-surface accounting remains open | Open against Gateway contract | Open against Gateway contract |
| Topic workspace, exact native resume and cold replacement | Existing path plus per-topic workspace work. Cold migration needs the same test across connectors | Same session through skill refresh passed. Conversation rebuilt the missing native session with the exact retained quote and the selected project checkpoint. The joined Codex–Claude round trip preserved both native sessions, the topic generation, a quoted Codex answer and the project checkpoint. Owner prepare/commit of a workspace migration and same-session transcript relocation are fixture-qualified in the SDK, console and Code Mode workers ([migration](../../docs/topic-workspace-migration.md)). Real CLI resume after relocation and live migration remain open | Qualified first turns and interruption. Goose ACP loaded its exact native session in a fresh process and recovered the prior original at the loopback provider. Goose resumed the same Gateway topic across a Gateway restart and Telegram/Conversation, against a local provider. Production activation and cold fallback remain open | Qwen and MiniMax resumed the same CLI session in a fresh process with prior context. Qwen has scoped topic code. MiniMax has no joined topic evidence |
| Identity guidance, shared skills and enabled tools | Incumbent loaded configuration | Shared skill revision readback proved by fixture. Check actual loaded guidance and full catalog per live body/turn kind | Standing identity at agy's system prompt append slot: the real agy CLI against a loopback Gemini endpoint ends its provider-facing system instruction with the identity on fresh and loaded sessions; the worker attests the digest before Gateway commits. Muse receives it as `run.system_prompt_append`, read back from its durable run record (real binary, echo provider). Live selection on a receiving topic remains open. Check loaded guidance, tools and skill refresh. Goose fixture required a pinned patch for complete catalog verification | Check effective catalog and guidance. Qwen isolated settings turn off extra provider calls from native features |
| DMK read and write | Existing receiving tools | Paired read and write passed against a disposable DMK store using the receiving DMK release and interpreter. Live write acceptance remains open | Both have isolated selected-record reads. Authorized write proof remains open | Open |
| Matrix private messages, /we and authorized Tribu tools | Existing receiving scope and tools | Real signed private route verified. Live topic tool inventory and receipt evidence must be scoped to the selected operation | Isolated signed read/reply. Antigravity live evidence is a separate route. Goose pending activation | Open |
| Cross-topic delegation, visible destination and return incorporation | Native route plus joined tests. Visible handoffs now default on for owned topics: Codex destinations get request, start, result and terminal-state notices in both topics; portable destinations add caller-topic notices beside their existing report. Store fixtures only. Live Telegram receipt remains open. A joined fixture steered two attributed requests into one running destination turn behind a later human input, each with its own returned result | Progress and final, then retained canonical result recovery without replay, passed in fixtures. Fresh joined human-facing handoff remains open. Attributed requests can steer a running turn that negotiated native steering, behind the paired human; this source path has no joined Claude fixture yet | Paired Codex-to-agy and agy-to-Codex handoffs passed in the joined test. The agy-started return was used in the same native history. The Codex recipient uses a fixture. Goose remains open | Open |
| Disconnect/restart, journal fence and duplicate suppression | Incumbent exact receipt and recovery paths | Signed return crash passed in isolation. With the named Gateway and TeleDaimon executables, an adapter-only restart delivered confirmed-unsent results once and preserved an uncertain Telegram acknowledgement without replay. The same Claude topic accepted another original afterward | Both have signed loopback interruption evidence. Live restart and ordinary Telegram migration remain open | Qwen isolated exact load and denial tested. MiniMax fresh-process load tested with four provider requests for two turns. Determine why before certifying one intended request per turn |
| Usage, alerts and limits in the UI | Native usage and limits route | Claude usage adapter and account readback. Verify UI behavior and configuration refresh on each deployed surface | Open | Open |
| Agent questions, plans, review, forks, subagent and background lifecycle | Multiple native App Server entry points and projections | Inventory each supported native workflow and its projection. Ordinary text and goal tests do not qualify these controls | Open | Open |

Owning work and qualification procedures are in
[Matrix #497](https://github.com/AlterMundi/daimon-matrix/issues/497),
[App #452](https://github.com/AlterMundi/DaimonApp/issues/452),
[App #1104](https://github.com/AlterMundi/DaimonApp/pull/1104),
[App #1105](https://github.com/AlterMundi/DaimonApp/pull/1105),
[App #1123](https://github.com/AlterMundi/DaimonApp/pull/1123),
[App #1135](https://github.com/AlterMundi/DaimonApp/pull/1135) and the
[Claude joined qualification guide](../claude/README.md#signed-interop-with-the-native-sdk).
The minimum Rust candidate recorded in Matrix #497 is Goose. The historical
DaimonCraft design has separate evidence requirements.

### Current ITACA receiving evidence

- ITACA selected Gateway source `30457a6a` with the paired Qwen and MiniMax
  workers from the same qualified tree. It includes the coordination and
  long-turn behavior already selected at `e672ae6c` and adds the qualified
  native steering paths. The existing native collector and uncertain
  inputs survived the scoped switch. The exact release passed the paired
  Qwen and MiniMax Gateway fixtures. First live topic replies remain open.
- The selected Gateway has distinct Antigravity, Muse Code, Qwen Code and
  MiniMax Code topics. Qwen and MiniMax were opened empty with their native
  profiles selected before inference. Both signed worker profiles expose
  the receiving status, shared skill and DMK readers. The Qwen worker still
  needs its Singapore Token Plan credential. MiniMax's isolated Global
  Token Plan OAuth profile is selected. Its real model completed a paired
  Telegram and Conversation fixture through the selected Gateway artifact.
  The test recovered a marker from the same native session and observed
  the Conversation original and reply on the same synthetic Telegram
  topic. MiniMax also delegated one request through the native controller
  and incorporated its canonical return on the original session.
  Neither new topic has an observed live reply yet.
- Antigravity CLI 1.5.19 and the selected Google account completed the
  joined two-surface fixture with Gateway's ordinary projection settings.
  The Telegram original produced a full Conversation presentation item.
  The owner-socket Conversation continuation recovered a synthetic marker
  from the same native session and returned its result to Telegram. The
  fixture kept its receiving surfaces, topic and workspace isolated. The
  earlier live uncertain originals were preserved.
- Qwen and MiniMax tool-boundary and native correction tests passed on the
  pinned binaries against isolated providers. Gateway fixtures confirmed
  same-turn attribution, uncertain retention and ordinary next-turn
  delivery for a correction proven unsent. These changes are candidates
  for deployment and live topic acceptance.
- The signed Muse Code topic is bound to its native worker. The selected
  automatic worker still cannot attest the Contributor subscription.
  Keep the original unsent and continue only through the selected payer.

### Earlier receiving evidence

Antigravity has a live ITACA topic. Qwen Code and MiniMax Code have verified provider turns. Their Gateway routes share the same native-session and exposure journal and passed isolated checks. Verify signed receiving admission and real topic delivery with the selected Singapore and Global Token Plan accounts before inviting live use. Create one named
Conversation/Telegram topic per harness when its receiving binding is ready
for live user testing. Muse Code is on hold
pending Meta's response to the submitted support case. Check the response before
resuming the subscription-backed trial.

ITACA has distinct Cluster target profiles for Qwen Code 0.28.7 and
MiniMax Code 0.8.0. Two current signed siblings confirmed the same
predecessor used for the Qwen target-owned custody and prepared enrollment
intent. The Qwen pilot from App #1123 also builds over the selected ITACA
Gateway with its native resume and journal tests passing. Signature,
receiving body activation, and its live topic are still pending. The
incumbent owner observation role has expired. A kernel-verified local
socket read matched the scoped Matrix service and the installed visibility
document still matches its signed runtime. The isolated renewal and visibility
rebind checks pass. The previously signed Goose successor must be reconciled
before signing a Qwen successor from the same predecessor.

MiniMax Code's isolated Global subscription sign-in timed out without an
account credential. Its target profile is prepared. Its live payer and
Gateway worker still need qualification before topic activation.

The ITACA `agy` 1.5.18 probe
negotiated ACP v1, opened a sandboxed session, selected Neon with medium
reasoning and received the expected synthetic reply from the selected
account. The common ACP client then reopened the exact native ID in a fresh
process and recovered a synthetic marker from the earlier turn. Its live
check also kept a denied admission and a missing session unsent. The server
advertised image input. A real PNG reached the model as ACP image content.
The Gateway image worker also passed the retained digest check and kept
modified bytes unsent. The joined test sent distinct images from Telegram
and Conversation to the same native session and verified the Telegram
reply reference. The model and signed reader were real; the surface clients
and topic were disposable fixtures. Gateway records an ordinary agy input
as incorporated when the active prompt streams its first nonblank model
text from the committed native session. The session load and submission
decision are not incorporation receipts. Result settlement remains separate.
An explicit Gateway foreground profile wires agy through the common ACP
worker and keeps the SDK/local-provider protocol available for existing
profiles. The worker qualification checks selected tool use, journal
refusal, and same-session continuation. The ITACA topic has a recorded live
Antigravity response. A disposable Gateway exchange across Telegram and
Conversation reused the same native session. The signed body profile also
identifies the receiving being in a fresh process and on resume.

A real agy probe sent a second prompt while its first text turn was active.
Both prompts completed in the same session, but the correction marker appeared
only after the first prompt's terminal acknowledgement. This shows live
same-session queueing for that action. A separate probe sent the correction
while a selected MCP tool was pending. The second request received JSON-RPC
`-32603`, and the original turn completed with its original marker.
The tested path therefore has no qualified in-turn receipt. Compare the
specific provider and adapter versions at a tool boundary and after reconnect
before advertising steer on this route.

On the Gateway path, a correction for an active Antigravity turn queues
under the same topic. A Gateway integration fixture holds the native final,
submits the correction through Conversation while the Telegram turn is active,
and verifies that no second native turn starts until the final is released.
The worker then resumes the exact native session, acknowledges the correction
once, and produces a separate result in that topic.

The real agy test reads an installed fixture skill, searches DMK and reads
the selected original. The staged ITACA binding separately verifies the
installed catalog and the existing owner-selected DMK pool through the signed
body. Complete coordinator access, tools needed by some skills, durable memory
writes, interruption and broader receiving equivalence are still open.

Muse Code 1.4.25 answered the `muse serve` MSP handshake with its echo
provider. The exported stable schema includes native start, resume, steer
and interrupt. The [MSP foreground candidate](../muse/README.md) passed
exact session resume across processes, journal denial and missing-session
refusal on the installed echo provider. ITACA now selects the official
Canary channel. Stable and Canary both returned an empty visible model
catalog with the selected credential. A clean Canary configuration reproduced
the failure, and the explicit model probe was refused by Meta. A prior
interactive reply is retained, with no model ID in its export. Meta acknowledged
a support case about the empty catalog on the selected paid account and the
availability of nonprofit research or open-source discounts or credits. Checking
that response is pending. A real subscription-backed MSP turn and Gateway topic
binding remain open.
Its exact-turn steering and stable command IDs are
useful candidates for the existing Gateway acceptance contract. ACP v1
for Muse is a separate experimental route.
[MSP wire guide](https://meta-models.github.io/muse-code-sdk/1.4/guides/msp-wire/) ·
[Muse ACP](https://meta-models.github.io/muse-code-sdk/1.4/guides/editors-acp/)

Use the selected release binary with the signed Claude qualification in
`tests/foreground_signed_io.py`. With `FOREGROUND_TEST_TELEGRAM_TOPIC=1`,
run the visible handoff, same-turn steering, adapter recovery and harness
switch cases independently. The fixture seeds an existing embedded Telegram
installation, then drives the named Gateway and TeleDaimon roles with a
loopback model provider and disposable accounts. These checks exercise the
host, journal and projections, while live paired acceptance also requires
the selected OAuth account and actual topic receipts.

Run the DMK write case with `CLAUDE_TEST_DMK_SCRIPTS` and
`CLAUDE_TEST_DMK_PYTHON` selected from the receiving DMK release. The fixture
creates its own database and binding. Running it against another checkout or
interpreter does not qualify the installed DMK tool.

The selected Claude CLI exposes native set, inspect and clear through
[`/goal`](https://code.claude.com/docs/en/commands). Treat Codex-style pause
and resume as separate controls. A plain argument to Claude's native command
can set a new condition, so forwarding a control as a condition cannot
establish pause or resume parity.

Run the stack checks through the actual receiving surfaces and operation writer.
For a shared feature, use the same acceptance assertion per adapter. For a
provider difference, record the exact adapter, actual account class and observed
semantic difference. For upstream reports, retain synthetic originals and the
minimum event trace needed to reproduce the difference.
