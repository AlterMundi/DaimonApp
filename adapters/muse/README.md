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
A settled Muse quota receipt can confirm work on the native turn when Muse
reports assistant text or a tool call. Missing work evidence remains unknown:
Muse can run workspace hooks before the first provider request. The terminal
quota response alone cannot establish that resubmission is safe.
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
result to the original request and returns it to the caller. The per-profile `--controller-v1` worker option enables outbound controller
calls when Gateway grants the committed turn controller access. The MCP tool
is selected for that native session. Gateway accepts a call only after Muse
reports the matching original and the worker sees a native tool receipt for
that operation on the same turn. The MCP bridge's access stays in the
worker's per-attempt runtime directory. Roll out the compatible worker and
Gateway together before enabling the option. Restart or rollback uses the
same worker attempt and controller receipts. Visible handoff reports,
mid-turn steering and Matrix messaging remain separate capabilities.

Run the local journey with the real Muse executable and a disposable echo
account home. The native launcher script can use HOME to resolve its binary, so
use the exact installed binary for this fixture.

```sh
python3 -B tests/muse_topic_io.py /path/to/telecodex /path/to/installed/muse-bin
```

This journey has no Meta requests. Live topic activation requires its own
authenticated receiving selection and a verified subscription-backed reply.
[MSP wire guide](https://meta-models.github.io/muse-code-sdk/1.4/guides/msp-wire/)
