# Contributing to the maintained fork

Use English for code, documentation, issues, commits and PRs. Link an implementation PR to its owning repository issue and, when applicable, the Matrix parent. Preserve upstream's MIT license and propose focused, generally useful changes upstream after qualification.

Review the final diff and run the checks for the changed behavior before publishing. The author can do both and publish directly. Delegate a focused review to a subagent when another pass is likely to catch a concrete problem. A separate session or reviewer approval is optional.

For credentials, ingress durability, session binding, migrations and authority changes, verify the affected boundaries in the receiving system. Cover own, foreign, anonymous and changed-selection cases where they apply. Preserve authentication, grants and private state through the existing writer. Record the review, checks and deployment as observed.

Reuse a coherent passing CI baseline for unchanged behavior, naming its exact source and the subsequent delta in the PR. Recheck corrections against affected invariants instead of restarting unrelated audits or compatibility suites. Read and report infrastructure/provisioning failures separately; never describe them as passed tests. An unrelated runner prerequisite does not invalidate retained evidence or become a deployment gate for unchanged features.

Run cargo fmt --all --check, locked text-only tests and clippy; optional audio changes must also pass locked all-features tests/clippy. On a draft, CI runs only the quick jobs and ends red in `text` and `v1-acceptance`: nothing merges on it. Mark the pull request ready for review to run the full battery, once, when what ships together is in it; go back to draft before pushing more fixes. Relevant CI qualifies Linux/macOS text builds with the committed toolchain. Test actual SQLite transactions/restarts, loopback HTTP and native App Server attachment where relevant. Unit tests alone do not prove live Telegram or native model delivery.

Lifecycle fixtures wait for the exact persisted outcome or transport receipt they
assert. An idle session or terminal local audio state does not prove a later
journal commit or upload acknowledgment; use bounded observation of that boundary
instead of a sleep or an unrelated presentation flag.

Parallel load and control-flow fixtures use synthetic workers with zero inference.
When semantic qualification requires a real model, start with Luna low and move
to Sol low or medium only when the case requires it. Preserve ordinary human
session model defaults. Reuse retained outcomes instead of repeating paid work
to repair a test verifier.

Keep credentials, numeric human allowlists, body bindings, private endpoints and conversation databases local. No changes may silently reuse another bot's polling consumer, import unrelated native history, replace owner identity/authentication or introduce Matrix polling/autonomous peer replies. A human-authorized listener starts only through an explicit local setup action.

Document exact deployment reference/hash, feature set, local prerequisites, health checks and rollback. Preserve input journals/offsets and report ambiguous effects honestly.

Update the owning issue when the diagnosis, blocker, acceptance or rollout
changes. Update the maintained project status view in the same increment
when that change affects what is usable or what work remains. For harness
support, use [the Gateway capability inventory](adapters/acp/gateway-coverage.md)
as the status view. Separate implemented, fixture-qualified, served and
live-observed behavior. Link the evidence and the next unresolved check
instead of maintaining a second copy of the work log.
