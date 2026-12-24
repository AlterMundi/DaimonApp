# Reference adapter

The smallest implementation of the core adapter contract
([`daimon-core::contract`](../../crates/daimon-core/src/contract.rs),
core-spec A.3 and A.4). It speaks the contract over standard input and output,
one JSON frame per line, and runs a deterministic **fixture backend**: no
model, no network. Scripted replies, refusals, quota results, crashes and
lost outcomes are selected by directives in the original's text
(`[fixture:...]`, listed in [`src/fixture.rs`](src/fixture.rs)).

```
daimon-reference-adapter --profile <profile> --state-dir <dir> [--version <v>]
```

Profiles (A.4):

| Profile | Declares |
|---|---|
| `minimal` | `resume`, native `interrupt`, `acceptance_receipt` (attestation instead of identity readback; no steer; no native goal) |
| `canary` | minimal; follows no directive and answers `Canary reply NONCE` to daimon-deploy's canary, one explanation to anyone else: the zero-quota conversation of a production entry (docs/daimon-deploy.md) |
| `rest` | minimal, one audience per turn, + `interrupt_at_rest`: no steer, so the core emulates it by ending the turn at rest (contract 1.11, as Antigravity over ACP) |
| `steer` | minimal + `steer` (incorporates) |
| `steer-declines` | minimal + `steer` that always declines |
| `controller` | minimal + `controller_tools` |
| `external-writer` | minimal + `external_writer` |
| `stop-hook` | minimal + `steer` + `controller_tools` + native goal without pause: continuations are asked of the core by a stop hook (the Claude form of J5/J7) |
| `native-goal` | minimal + `controller_tools` + native goal with pause (the harness suppresses its own continuation) |
| `end-worker` | minimal, but `interrupt` by the proven equivalent (the core ends the worker) |
| `journey` | everything the test entry's journeys use: `stop-hook` + `external_writer` |

The native record of each native session (what the harness received, its
turns and their outcomes) is kept in `<state-dir>/native-<id>.json`; it is the
"native record" journeys read, and the evidence the adapter reports when the
core reopens a session after a restart.

Freehand over ACP may be added later as a second backend behind the same
adapter, outside the gates (core-spec A.4).
