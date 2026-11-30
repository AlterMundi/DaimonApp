# Muse MSP foreground candidate

This client uses the installed `muse serve` session protocol. It opens a
durable session in the selected workspace or resumes the exact retained
session. Gateway's caller must retain the UUIDv7 command ID and native
session before allowing the client to send an original. The worker verifies
the matching acknowledgement and terminal event before returning a reply.
A lost or unconfirmed result retains the command ID and native session
for reconciliation. The client sends each command once.

Muse Code 1.4.26 grants `sessionMcp` and accepts a replacement
`config.mcpServers` catalog on `session/resume` in a fresh host process.
The isolated test verifies that the resumed native session lists only the
new session-scoped entry. This qualifies catalog replacement. A live
controller call still needs an exact native tool receipt and the Gateway's
journaled authorization for the current turn.

The loopback MCP qualification waits for the selected server to become
connected before admitting the prompt. On Muse Code 1.4.26, the selected
tool is offered under its namespace and `denyUnmatched` rejects it without
an applicable rule. The isolated `onRequest` test approves only the
exact session, turn, tool, arguments and current approval requirement.
The ensuing `item/started` and `item/completed` carry the same call
identity, and the next model request contains the tool output. The fixture
has no live credentials or production approvals.

```sh
timeout 30 python3 -B tests/muse_mcp_io.py /path/to/installed/muse-bin
```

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
An owner can set `"trustWorkspace": true` in the private worker profile
to load skills and rules from the selected topic workspace. This uses Muse's
per-process trust flag and leaves the tool approval mode and sandbox options
as configured. Keep the option unset for workspaces that have not been selected
for trust. On Muse Code 1.4.26, `skill/list` on an isolated native session
listed a project skill only with this flag.

Check the effective subscription with `muse usage --json` using the same
binary, home and environment as the worker. A visible Contributor model
or an MSP credential-lane label alone does not verify the subscription.
The Meta worker checks the allowance before opening a native session or
registering the original for submission. Missing evidence leaves the
original retained. An explicit echo profile with its own home is used for
isolated tests.

The normal routed Gateway owner authenticates the configured Matrix body
before the worker opens a session. MSP resumes only the native session retained
for the selected owner, workspace and generation. Gateway records the UUIDv7
command before allowing submission. The owner can opt in to coordination by
setting `matrixTools` with the signed `body` and its existing
`matrixStatusCommand` alongside `trustWorkspace: true`. Gateway grants the
controller only to paired work. The Muse adapter waits for exact input
acceptance and approves only its own controller tool with a single-turn
native requirement. It forwards the matching started call and delegates each
operation to the same Gateway controller as the other harnesses. The per-turn
MCP credential remains in a private file removed when the worker exits.
On a canonical return, Gateway checks the recorded requesting native session
before admission. This path does not provide in-turn steering or Matrix
messaging.

The optional Gateway argument runs an attributed request through the built
Gateway. Muse discovers the exact accepted original, sends work to a second
topic, and resumes the same native session with the verified canonical result.
The fixture checks the target's single accepted instruction and the two
distinct receipts on the requesting session.

```sh
timeout 45 python3 -B tests/muse_mcp_io.py /path/to/installed/muse-bin /path/to/telecodex
```

Run the local journey with the real Muse executable and a disposable echo
account home. The fixture checks a Telegram original and its native response
through Conversation, then sends from Conversation to the same native session
and verifies both Telegram publications. It also verifies that `/new` opens a
separate native session only on the next input. The native launcher script can
use HOME to resolve its binary, so use the exact installed binary for this fixture.

```sh
python3 -B tests/muse_topic_io.py /path/to/telecodex /path/to/installed/muse-bin
```

This journey has no Meta requests. Live topic activation requires its own
authenticated receiving selection and a verified subscription-backed reply.
[MSP wire guide](https://meta-models.github.io/muse-code-sdk/1.4/guides/msp-wire/)

## Native input and interruption receipts

The worker reports incorporation after MSP records the exact user text with
the selected session, turn and command ID. The Gateway can use that receipt
to project the original before Muse finishes answering. An unrelated item
or a turn-start acknowledgment alone supplies no incorporation receipt.

When Gateway negotiates targeted interruption, the worker uses
[`turn/interrupt`](https://meta-models.github.io/muse-code-sdk/1.4/generated/msp/methods/turn-interrupt/)
with the selected native turn ID and a distinct command ID. The matching
cancelled terminal event is the settlement evidence. A completed answer can
still win the race. Without a terminal receipt, the original remains
uncertain. Echo and wire fixtures qualify these controls without a Meta
provider request.

MSP documents [exact-turn steering](https://meta-models.github.io/muse-code-sdk/1.4/generated/msp/methods/turn-steer/).
The installed 1.4.26 echo host returned an accepted steer acknowledgment
whose turn ID differed from the requested active turn. The original
completed. Neither the live user items nor a fresh session resume showed
the exact correction or its command ID. Gateway therefore has no verified
incorporation for this path. The paired topic keeps its existing queued
input behavior until native steering is qualified.
