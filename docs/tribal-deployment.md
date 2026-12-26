# Native Codex deployment for tribal embodiments

This maintained AlterMundi fork builds on [Headcrab/telecodex](https://github.com/Headcrab/telecodex), retaining its MIT license and native Codex App Server integration. Matrix parent [234](https://github.com/AlterMundi/daimon-matrix/issues/234) and this repository's issue1 own this delivery. Portable distribution lives in AlterMundi/Skills; secrets, human allowlists, service configuration and body bindings remain local.

## Build the selected revision

Use an exact reviewed 40-character Git commit, the committed Cargo.lock and Rust1.95.0 (the qualified toolchain in rust-toolchain.toml). Do not resolve a moving branch during deployment. Unix Linux/macOS are the intended text deployment surfaces; CI qualifies both. Existing upstream MSRV1.85 is retained in Cargo metadata, but this fork's locked release is qualified with1.95.0, not a claim that every optional platform dependency runs on1.85.

```bash
cargo build --locked --release --no-default-features
cargo test --locked --no-default-features
```

Text-first deployment needs no transcription model, ONNX runtime or ffmpeg. Audio transcription is an explicit build/configuration choice; upstream's default feature remains available. Build numbers are deterministic (0 unless TELECODEX_BUILD_NUMBER is explicitly set); building never modifies a repository counter.

## Local bot and harness binding

Create a dedicated bot through BotFather and enable its private-chat topics. Do not reuse a bot whose getUpdates stream is already consumed by another gateway. A bot's token file must be a small owner-owned regular file with mode0600; its containing directory should be0700. Token file reads reject symlinks, FIFOs and files accessible by another user. Never put the token in repository configuration, command arguments or logs.

Copy tribal.toml.example to a private local configuration and select the exact numeric human Telegram ID before starting. All absolute paths, the allowlist, Codex executable and body-specific settings are local. Preserve the embodiment's existing CODEX_HOME, authentication, owner-selected AGENTS, skills and DMK binding. Do not copy another harness's prompt, identity or memory database.

Set codex.shared_app_server=true to use the existing native `codex app-server proxy`. This requires a Codex version whose native CLI supports that command; verify `codex app-server proxy --help` locally. The managed proxy carries raw WebSocket bytes rather than JSON-lines RPC. This fork performs the native HTTP upgrade and WebSocket framing, as verified against the official release protocol in [Matrix239](https://github.com/AlterMundi/daimon-matrix/issues/239). The bridge must use the same home/account as the existing interactive harness. Proxy failure is reported; it does not silently select another harness or discard a missing saved thread.

First qualify the existing native proxy without loading bot configuration or starting inference:

```text
telecodex --probe-native /absolute/path/to/existing/codex /absolute/existing/workspace
```

The optional `--create-thread-probes` flag explicitly creates two distinct empty native contexts, still without any model turn. Empty contexts have no persisted rollout before a first native turn, so this check does not qualify restart/CLI resume or live Telegram. Those checks use completed human turns during bot activation. Startup handshake/initialize failures are bounded and do not fall back to a replacement harness.

Explicitly start the configured binary for a human chat listener:

```text
telecodex /absolute/path/to/local/telegram.toml
```

Installing a skill does not start this process, install a user service or read the bot token. A service is a separate explicit owner-local deployment choice. Telegram long polling is authorized ingress for human messages. It creates no Matrix inbox watcher, peer reply service, scheduled inference or identity replacement. Optional history sync/cleanup and lifecycle notifications are disabled by the tribal configuration.

## Topic continuity

The key is the Telegram chat ID plus topic ID. `/topic Name` creates a new topic in a BotFather-enabled private chat or a configured forum. It copies workspace/settings and starts with no inherited Codex thread; unrelated CLI history is never auto-attached in the tribal configuration. The first human turn creates that topic's native thread; subsequent turns resume the saved thread. `/new` starts a fresh native context in the current topic. `/use THREAD_ID_PREFIX` is an explicit human choice to select existing history.

Use `/status` to obtain the native thread identifier when intentionally continuing that conversation with `codex resume THREAD_ID` in the existing CLI. Resuming a Telegram thread does not adopt unrelated private sessions into DMK. Two topics retain separate bindings across a bridge restart even when their workspace is identical.

## Input durability and uncertain effects

Each authorized Telegram update's bounded raw payload and the polling cursor commit in one SQLite transaction before dispatch. Exact duplicate update IDs do not re-execute; the same ID with different content is refused. Queuing/starting a native turn is linked to that admitted update. Text appended to an active turn is durably linked before transmission; acknowledged input shares the turn's outcome. Sent but unacknowledged input stays undetermined and is never automatically submitted again. Only a definite rejection permits queue fallback.

Native thread bindings persist as soon as the harness returns the thread identifier, before the first turn starts. A failed turn retains that binding. An unavailable saved thread also retains its identifier and input; recover its native history or use an explicit human `/new` to create a fresh context.

After a bridge restart, previously unfinished updates retain their raw payload and become undetermined rather than being automatically replayed. `/status` exposes the authorized user's uncertain update IDs. Inspect the topic's native history and explicitly retry only when the human intends it. A delivery failure can leave an externally completed effect uncertain; neither a local offset nor handler completion proves the human received a reply.

The SQLite database contains private human messages and native thread bindings. Keep it owner-local and back it up through SQLite's backup API before upgrades. Keep token files and database snapshots out of GitHub, shared skills and collective memory.

## Release and rollback

Record the exact reviewed source commit, binary SHA256, toolchain, build feature set and current local configuration. Verify actual native writers are idle, or use a qualified writer-preserving handoff with native reconciliation, before stopping the selected consumer and replacing its binary; back up the installed binary/configuration and verify a SQLite snapshot. Preserve the token, allowlist, native auth and thread map. Start one consumer and check getMe, private-topic support, the configured human ACL and two independent topic sessions against the actual native harness.

Rollback replaces the binary and any explicitly changed configuration with their saved versions. Do not automatically restore an older database or roll back the polling offset: that can erase accepted input or repeat external effects. Additive incoming_updates state is retained. If a data recovery is required, first preserve the current database and inspect undetermined updates and native history.

Live bot acceptance requires its dedicated local token and a human-originated message. Unit/loopback/native proxy checks qualify code and harness attachment separately; they do not claim a real Telegram exchange.

### Memory: DMK v4 before this release

From this release on DaimonApp reads only a memory binding of DMK v4 or later. With an earlier DMK it refuses the
binding and says why: that conversation has no memory until DMK is updated. Nothing is lost and nothing is written elsewhere.
Whoever runs the installation does the update, in this order:

1. Install a DaimonApp release that accepts both bindings (the one before this change), and let every conversation cross to it.
2. Update DMK to v4 or later, with the steps of `docs/dmk-naming.md` in daimon-memory-kit.
3. Install this release.

The way back is the reverse: DaimonApp first, then DMK.

### Reattach an existing native writer

For a qualified shared-daemon handoff, the successor can attach its collector
through the existing owner-only `session_control` socket:

```text
telecodex --control CONFIG attach-active CHAT TOPIC NATIVE_THREAD NATIVE_TURN
```

Select exact native references from retained state and fresh native observation.
The configured control human must still own the allowed session and exact native
binding. This operation subscribes only to the selected live physical turn; it
does not submit another prompt, change goal metadata, release a maintenance hold
or authorize Stop. Active goals can continue under their existing native state;
paused and blocked goals retain their state. If the physical turn completes or
changes before attachment, no kickoff is permitted. Inspect the retained native
result rather than repeating its input. Dedicated bounded I/O uses its existing
deadline/reconciliation route.

`attachment_queued` acknowledges only admission. Confirm native execution
correlation and the returned result separately. Uncertain original ingress stays
retained; attachment does not mark it settled or rewind the polling offset.
For routed work, the original local execution, explicit presentation mode and
immutable input/return associations are retained. Legacy accepted executions
without retained mode evidence reject attachment; inspect their canonical native
results through the existing reconciliation surfaces without replay. Existing
native collectors subscribe immediately even above the successor's worker limit;
new enrolled kickoffs wait until that observed count is below the limit.
There is no automatic startup attachment or resumption. The operator must
qualify the old-to-new native lifecycle and exact candidate artifact before
using this route on an active receiving listener. The opt-in
`tests/handoff_native.py` retains that native evidence; `tests/attachment_io.py`
checks the simulated restart, owner, goal and changed-writer boundaries.

## Keep completed messages in Telegram history

A native turn may contain several completed commentary messages before its final
answer. Each completed commentary is published permanently and its Telegram
message references are then protected from later preview edits. The final answer
is published once; finishing a turn whose last message was already committed
does not duplicate that message. Long completed messages are split without
truncating their stored text.

`use_message_drafts=true` uses Telegram drafts only while the current message is
streaming. Those previews are temporary and can disappear. Select
`use_message_drafts=false` for a persistent, edited preview instead. In either
mode, completed commentary must remain in history while the turn continues.
The native thread and input journal remain unchanged.

For completed messages only, set `telegram.show_unfinished_messages=false`.
This suppresses streaming text, tool-progress previews and initial placeholders,
including drafts when `use_message_drafts=true`. Each completed commentary and
the final response are still published permanently, with normal long-message
splitting. Interactive approval prompts and final error reports remain available.
The default is `true`, preserving existing preview behavior.


## Matrix integration and current profiles

Use [Matrix current architecture and profiles](https://github.com/AlterMundi/daimon-matrix/blob/main/docs/current-architecture.md)
and its CURRENT-STATE for actual receiving evidence. Telecodex owns topics,
input journaling and native conversation admission; Matrix owns social identity,
Tribu authorship and signed public reply. Matrix message intake is not inference.
Source's bounded paired-human topic is named I/O, while the public channel
remains Tribu. Existing `/tribu` controls keep their names. A topic/native turn,
a transport ACK, a model completion and public reply delivery are distinct facts.

Maintain private input and native histories through upgrades. An uncertain turn
requires reconciliation, never a blind replacement or replay. Global Stop
requires a fresh genuine human request for each operation; a deployment, old GO,
Resume or peer request does not provide it. The current human-triggered deadline
is not a provider spending fence. Peer attention and multi-session routing need
the separately selected Matrix designs, not an installation-side default.

### Missed Nexus report terminal events

An accepted Nexus reflection can retain its final while the terminal stream event
is lost. The adapter selects only accepted/uncertain requests whose owning local
collection has ended and whose recorded native thread matches the frozen target.
It reads the exact admitted native turn through existing metadata inspection and
records only an observed terminal status/final through the existing receipt outbox.
Local completion is selection evidence, never proof of native completion. No
question is replayed, no thread is replaced, and unavailable observations retain
uncertainty. Explicit `/nexus reconcile` remains available. A missing dispatch
acknowledgement is a separate condition and does not authorize this recovery.

The automatic lookup requests native `itemsView: "summary"`. The receiving
native ThreadStore summary preserves the actual final agent item without
hydrating every tool item from many turns. Explicit full-history reconciliation
retains its established path. A summary or missing final is never synthesized
into a reply. The process fixture asserts the bounded summary-view request.

### One recovery after proven uncommitted dispatch

A dispatch helper failure can leave a request remotely queued before any native
input was possible. The poller may recover that same request once only after a
fresh owner inspection reports queued/no dispatch and current route/identity,
worker and maintenance checks pass. The local record must show no dispatch,
collector, native turn or echo, and the exact dispatch-acknowledgement failure.
A retained marker bounds recovery even when the helper fails again. Changed
source/binding, a committed dispatch or missing native acknowledgement never
qualifies. Uncertainty is retained; no new request ID or human input is invented.
The first local receipt also freezes the current human Stop admission epoch.
Recovery cannot cross that epoch, including a stop arriving across worker lookup.
Legacy entries without this evidence remain retained for explicit review; a
later active session alone never proves an old input should resume.
