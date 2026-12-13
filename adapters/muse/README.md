# Muse MSP foreground candidate

This client uses the installed `muse serve` session protocol. It opens a
durable session in the selected workspace or resumes the exact retained
session. Gateway's caller must retain the UUIDv7 command ID and native
session before allowing the client to send an original. The worker verifies
the matching acknowledgement and terminal event before returning a reply.
A lost or unconfirmed result retains the command ID and native session
for reconciliation. The client sends each command once.

The local qualification uses Muse Code's echo provider with tools disabled.
It verifies a fresh process resumes the same native session, and that a
denied original and a missing session cause no provider submission.

```sh
MUSE_TEST_BINARY=/absolute/muse node --test adapters/muse/turn.test.mjs
```

## Gateway topic route

An operator can select a Muse-only target with `harness = "muse"` and
`interaction.muse_foreground.interaction_direct = true`. Select the installed
receiving binary and private worker profile with `gateway-worker.mjs --profile`
and use `--check-profile` for package preflight. The profile identifies the
absolute executable, its selected home, the provider and model. A Meta
profile selects `muse-wonder-1.0-contributor` using the current subscription.
The worker checks `account/read` in its native MSP host, with the Contributor
model already selected, before opening a session. It requires the account
login and rejects the stored and environment API-key lanes. Meta decides
whether the selected model is available to that account. The optional
`muse usage --json` read can explain allowance and resets when Meta returns
them. A missing usage snapshot does not by itself prevent submission.
The paired subscription worker selects the native trusted workspace and
disables the host sandbox. New sessions use MSP `allowAll`. An existing
session keeps its ID and the worker verifies the selected mode before
submitting new work. Isolated tests use an explicit echo profile with its own
home.

The normal routed Gateway owner authenticates the configured Matrix body
before the worker opens a session. MSP resumes only the native session retained
for the selected owner, workspace and generation. Gateway records the UUIDv7
command before allowing submission. Direct Telegram text and workspace status
are supported. The topic can receive private session work under a paired
human original (8 KiB maximum for attributed task text). Gateway binds the
result to the original request and returns it to the caller. Visible handoff
reports, outbound controller calls from Muse and Matrix messaging require
separate adapter support.

## Native acceptance and later originals

The worker offers `inputAcceptance` and `workAcceptance`. It reports
`input_accepted` once, at the first native item of the submitted turn other
than the user message. A quota refusal before any model step therefore never
marks the original accepted.

The worker also offers `steering`. After Gateway's decision it sends
`steer_ready`. A later original of the paired human in the same direct topic
then enters the running turn through MSP `turn/steer`, bound to the exact
running turn with `expectedTurnId`. Muse's accepted answer names the turn that
absorbed the input; the worker forwards it as `steer_accepted`, and the
topic's root reply covers both originals. A refused steer (the named turn is no
longer running) is reported as not submitted, and Gateway queues that original
for the next turn. A steer without an answer stays unconfirmed and is never
replayed. `steerSubmitted` in the outcome lists the injected corrections; a
quota refusal with a submitted correction is not bound for resumption.

## Home publisher

Muse 1.4.25 refuses per-session MCP admission
(`session_mcp_admission_unserved`, see below). The scoped Home publisher is
therefore a host setting: the owner profile may select `homePublisher`
(`command`, `base`, `grants`, as for Claude), Gateway sends the topic in
`topicId`, and while `<grants>/<topicId>.json` holds a current grant the
worker starts its `muse serve` host with
`-c mcpServers.home_publisher={"command":…,"args":[…]}`. Each host serves only
this topic's turn. On the installed 1.4.25 canary with a trusted workspace,
`mcpServer/readInventory` reported `home_publisher` as `connected` with the
tools `publish`, `read` and `set-visibility`; without a trusted workspace
Muse reports it `withheld`. Without a grant nothing is registered.

## 3D models and pictures

Muse Code 1.4.28 offers its `image_generation` and `asset_generation` (Meta
3D) tools to a headless `muse exec` run on the subscription, but a
`muse serve` MSP host withholds both: its recorded toolset has neither, and
a 3D request falls back to procedural geometry. A Meta profile therefore
registers the stdio MCP server `muse_3d` (`generation-mcp.mjs`) on each
topic host, beside the Home publisher. Its `generate_3d_model` runs one
bounded `muse exec` in the topic workspace with the profile's binary, home
and model (concept image first, then one model; Nano on every plan, Pro on
higher plans). `check_3d_job` runs `status` or `download` for an earlier
job ID instead of generating again.

Every job the service accepted is appended to
`<workspace>/.muse-3d-jobs.jsonl` (`daimon-gateway.muse-3d-job/v1`) with its
job ID, variant, package paths and digests, also when its files did not
arrive. Gateway gives Muse topics the turn output directory it gives Claude
topics; after a completed turn the worker copies each package saved during
the turn there (the model, its job receipt, the preview, the concept image
and the companions, at most ten files), and Gateway sends them to the
topic as files.

A PNG or JPEG picture the paired human sends to a Muse topic (4 MiB in all,
as for Antigravity) reaches Muse as an MSP image part and is saved as
`telegram_images/<sha256>.<ext>` in the workspace. The original names that
path so Muse can pass it as `image_path`; the 3D skill's cleanup pass turns
it into a render before the model is made.

## Subscription quota

Meta reports an exhausted Contributor subscription as `API error 429 ...
Subscription quota exhausted. Your usage window resets at <UTC instant>`.
The worker classifies that exact terminal as `subscription_limited` with
`reason: "quota_exhausted"`, window `provider_tier` and the reset. It reads
Muse's durable session log for the exact run: a run whose model request was
refused (HTTP 429, `tier_limit`) with no completed model step, no tool effect
and no native item other than the user message reports `workObserved: false`
and `quotaResumeBound: true`. Any other evidence, or a missing log, reports
`workObserved: true`, and Gateway keeps that result uncertain.

Gateway records a bound refusal as rejected before work. It tells the paired
human once per topic and quota window, in
`telegram.human_request_language` from `dashboard/alert_lexicon.json`
(`provider_quota_wait`), when Muse is available again (UTC). For topics in
`[interaction] muse_quota_resume_topics` (a list or `"all"`), the existing
recovery tick continues the work once after the reset: it observes the
subscription with `--observe-capacity` (four times five minutes apart, then
hourly, at most 24 times within a day), then admits one attributed
`quota_recovery` turn that quotes the retained originals of that quota window
as history. A newer human original supersedes it. Uncertain results are never
replayed. The notice promises the continuation only when the refused original
is bound for it (a direct text original in a selected topic with a known
reset); otherwise it asks the human to write again once Muse is available.

## Lean resume

`[interaction.muse_foreground] lean_resume_tokens = N` lets a topic whose
retained native session has grown start a fresh one. On each turn that would
resume a session, Gateway offers the threshold and a seed: the topic's
`CONTINUITY.md` checkpoint, its Gateway goal and the latest completed
exchanges (at most 24 KiB). The worker resumes the session, reads the prompt
tokens of its latest completed model step from the durable log, and only when
they reach the threshold opens a new host and a new session. The standing
identity stays at the system rank, and the seed is placed before the original
as a `[Gateway continuity block]`. `prepare_submission` carries the
`leanResume` receipt. Gateway accepts the new session only for the exact
offered predecessor, threshold and seed, and records `muse_lean_resume` in
the audit log in the same transaction. The previous native session stays on
disk as history; nothing is deleted.

## Standing identity

A selected standing identity reaches Muse as `run.system_prompt_append`, the
system rank of `muse serve`. The worker reads the run's durable
`runtime.session.metadata` record back and reports its SHA-256; Gateway accepts
the reply only with the selected digest. See
[Owner-selected standing identity](../../docs/interaction.md#owner-selected-standing-identity-for-claude-antigravity-and-muse).

## Pre-work acknowledgement capability

The installed Muse Code 1.4.25 canary rejects experimental
`session/start.config.allowedBuiltInTools` with
`built_in_tool_restriction_unserved` and
`session/start.config.admitSessionMcpServers` with
`session_mcp_admission_unserved`. An isolated echo host returned both
refusals before any turn. The process flags that withhold shell and
workspace writes do not attest the whole built-in and MCP catalog.
Enable acknowledgements only after a receiving host can verify the
restricted catalog before submission and resume the retained session
under its ordinary policy.

Run the local journey with the real Muse executable and a disposable echo
account home. The native launcher script can use HOME to resolve its binary, so
use the exact installed binary for this fixture.

```sh
python3 -B tests/muse_topic_io.py /path/to/telecodex /path/to/installed/muse-bin
```

This journey has no Meta requests. Live topic activation requires its own
authenticated receiving selection and a verified subscription-backed reply.
[MSP wire guide](https://meta-models.github.io/muse-code-sdk/1.4/guides/msp-wire/)
