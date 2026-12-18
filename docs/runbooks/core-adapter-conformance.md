# R4: adapter conformance (core rewrite, M2, M3)

This is the only supported way to admit an adapter to the new core
([core-spec](../core-spec.md) §5.1 R4, A.4). An adapter serves no conversation
through the core before it passes the suite for the profile it declares, and
it runs the suite again whenever its harness version changes (F16).

The core, the adapters and the suite live beside the old engine and are not
wired into production (M2, M3).

## What the suite checks

[`tests/adapter_conformance`](../../tests/adapter_conformance) runs black-box
cases of the adapter contract and of the core invariants through the real
core on a scratch store. It starts the adapter with `--profile PROFILE
--state-dir DIR` and an **empty environment**, and drives its fixture harness
with the directive vocabulary of the reference adapter (`[fixture:...]`, listed
in [`adapters/reference/src/fixture.rs`](../../adapters/reference/src/fixture.rs)).
A production adapter (M3) therefore ships a fixture harness that understands
those directives (for example a fake CLI or app-server), the way the reference
adapter's fixture backend does.

Each case declares the capabilities it needs and runs under every profile that
declares them; the others are reported as skipped:

| Case | Needs | Protects |
|---|---|---|
| `two_phase_submit` | — | prepare, prepared, commit; receipts |
| `worker_dies_before_commit_not_sent` | — | proven not sent, answered once |
| `exactly_one_terminal_outcome` | — | one `outcome` per turn; parts |
| `uncertain_on_missing_outcome` | — | `uncertain`, told, never replayed; the next message is served by a new worker; a human may send it again |
| `uncertain_after_worker_dies_exposed` | — | `uncertain`, never replayed, the next message served, after a crash |
| `quota_refused_before_work_no_provider_change` | — | F3, J12 |
| `quota_after_work_goes_to_reconciliation` | — | review I2 |
| `retained_unsent_retried_never_uncertain` | — | F10 |
| `restart_recovers_late_outcome` | `resume` | restart recovery |
| `declined_steer_stays_queued` | `steer` | B2 |
| `steer_offered_for_every_input_kind` | `steer` | F13 |
| `lost_steer_ack_across_restart` | `steer`, `resume` | B2, J3 |
| `lost_steer_ack_identical_text_needs_its_own_evidence` | `steer`, `resume` | M3-2: two steers with the same text, native evidence of one: only one is credited, the other stays uncertain |
| `interrupt_affects_one_turn` | `interrupt` (native or proven equivalent) | C8, F4 |
| `relocate_settles_only_when_confirmed` | — | F8, F9 |
| `controller_outside_turn` | `controller_tools` | F6; arbiter scope |
| `stale_capability_after_select_harness` | `controller_tools` | A.3 Controller |
| `goal_continues_while_progressing` | native goal | M3-1: distinct answers continue (5 continuations); only the session's explicit decision completes the goal |
| `goal_pauses_on_empty_continuations` | native goal | #1636: continuations that say nothing and run no tool are idle: paused after five |
| `goal_pauses_on_repetition_and_stays_open` | native goal | M3-1, #1636: the same answer each time with no tool run is paused after five; the goal stays active with the reason recorded, and a human message lifts it |
| `hold_suppresses_continuation` | native goal | A.3 Hold |
| `stale_or_paused_goal_never_continues` | native goal | B4 |
| `pending_human_original_goes_first` | native goal | B4 |
| `goal_pause_correction_restart_sequence` | native goal | the combined J5/J7 sequence (stop-hook form under `stop-hook`) |
| `answer_on_each_originals_surface` | — | F14, audiences |
| `consultation_one_owner_one_answer` | `controller_tools` | B3, J16 |
| `turn_completes_with_modules_stalled` | — | F11 |
| `stripped_environment_and_version_change` | — | F16 |
| `external_writer_reported_as_original` | `external_writer` | §6.2 |

## Procedure

1. **Check free space** on the build volume (at least 100 GB on hosts that
   share it) and use the shared Cargo target.
2. **Build** the adapter and the suite:
   `cargo build --locked -p daimon-conformance` plus the adapter's own build
   (for the reference: `cargo build --locked -p daimon-adapter-reference`).
3. **Declare** the adapter's capability profile and contract version: the
   adapter's first frame is its descriptor (`contract`, `harness`, `version`,
   `profile`, `capabilities`). The core refuses an incompatible contract
   major and an adapter without `interrupt` (native or proven equivalent).
4. **Run** the suite for that profile:

   ```
   target/debug/daimon-conformance --adapter <adapter-executable> \
     --profile <profile> --json conformance-<harness>-<version>-<profile>.json
   ```

   Exit status 0 only when every applicable case passed. `--case <filter>`
   reruns a subset while fixing.
5. **Record** the result in one line in the move record: harness, version,
   profile, contract version, passed/failed/skipped counts and the commit. A
   core configured with `require_conformance` serves a session only with a
   recorded pass for its harness version and profile
   (`Core::record_conformance`).
6. **After a harness upgrade** the core fences the session (`needs_probe`),
   sends `probe`, and with `require_conformance` keeps it fenced
   (`needs_conformance`) until steps 4-5 pass for the new version.

The reference adapter passes under all nine profiles in CI (job `core`):
`cargo test --locked -p daimon-conformance`.

## Production adapters (M3)

Each production adapter runs the suite with its native fixture harness
(`tests/native_fixtures`), configured as adapter arguments
(`--adapter-arg`). The routes are listed in
[`tests/core_routes/routes.py`](../../tests/core_routes/routes.py):

| Route | Adapter | Profile | Fixture face |
|---|---|---|---|
| `claude-sdk` | `daimon-claude-adapter` | `sdk` | `claude-sdk` |
| `codex` | `daimon-codex-adapter` | `app-server` | `codex` |
| `acp-goose`, `acp-antigravity`, `acp-muse` | `daimon-acp-adapter` | the agent's name | `acp`; `agy` for Antigravity, `muse` for Muse (`muse serve`) |

The profile `console` (Claude Code in tmux) was removed: the Agent SDK is the one way for
Claude (#1628) and no conversation of the new core used it. It
is last in commit `1ad13562` (#1722).

```
python3 -B tests/core_routes/conformance.py target/debug --json conformance-routes.json
```

runs every route (or the routes named after the target directory). For a
real harness, the adapter's arguments name the harness and its whole
environment, for example
`--native /path/to/claude --env HOME=... --env PATH=... --option model=haiku`
(the adapter passes nothing else to it, F16); `--option trace=1` keeps the
harness's frames in `native-trace.jsonl` for diagnosis.

Codex runs on the ChatGPT login only (#1633): the adapter starts it with
`-c forced_login_method="chatgpt"` and gives every thread the built-in
`openai` provider, which no configuration can redefine. So no API key (in its
home, its environment or a provider's own token) is sent, over WebSocket or
HTTP; the Codex fixture refuses a thread without both. A thread's saved
provider is part of it: the adapter resumes directly only a thread saved on
`openai`, and Codex refuses one saved on another provider at `thread/resume`,
before any model request. Such a history moves by C3's archive and seed path
(the old session archived, a seeded new one opened); the pin stays. Before
pinning a new stock Codex, run `python3 -B tests/core_routes/codex_billing.py /path/to/codex`
(no model and no network: loopback only).

## Known limits

- The suite drives behaviour through the fixture directive vocabulary. A
  production adapter's fixture harness must implement it; the cases cannot
  exercise a real model. Live checks of the real harnesses are recorded in
  the M3 gate record (docs/core-m3-gate.md).
- Audience-limited parts (`private=HUMAN`) are acted out only by the
  reference: a real harness has no audience marker, so the native fixtures
  never produce one and the case checks only that nothing private leaks.
- `pending_human_original_goes_first` checks the order of turns; the refusal
  itself is proven deterministically by the core test
  `continuation_check_and_durable_pause`, because a fixture harness does not
  fire its stop hook while a turn runs.

## Kit checks outside the suite

`tests/core_routes/kit_checks.py TARGET` drives the production adapters directly:
K1 (a second worker waits on the session lock before it takes the bridge socket,
so the owner keeps its hooks), K2 (a journal that cannot be written before the
prompt or a granted continuation is sent refuses the turn before work, zero
exposures) and K3 (a Codex goal change not yet confirmed by Codex, answered late
or refused once, is not reported as synced and grants no continuation). K9 is
the case of the owner's MCP servers ([core-rewrite-entry](../core-rewrite-entry.md))
on Codex and of every other profile's refusal; K10 and K11 check the refused
start and the entry's health; K12 that Codex starts none of its own servers
with a list; K13 that a topic gets its own Home grant only.

`tests/core_routes/soak.py TARGET --negative-control` disarms every fault and
passes only when the evaluator reports none of them as contained;
`tests/core_routes/soak_evaluator_test.py` checks the evaluator offline (a notice
about another original is not evidence).
