# daimon-deploy: production from releases

daimon-deploy is the one deploy tool for DaimonApp's running components. It
starts with the Gateway and TeleDaimon (the same binary, started as
`teledaimon`). It replaces hand-built selection directories,
per-release `deploy.sh`/`quiet.py`/`watch.py` copies and ExecStart drop-ins that
pile up; those scripts are retired and must not be used again. The tool and its
rolling selector live in `deploy/daimon-deploy/` and use only the Python
standard library (the selector also imports the release's own `dashboard/` and
`scripts/` packages). Every release carries its own copy of both.

## Model

- **Releases come from tags on `master`.** A release tag is
  `gateway-YYYY.MM.DD.N`. `daimon-deploy gateway tag --push` creates the next one at
  `origin/master`. The build refuses a tag whose commit is not on the default branch.
- **One directory per release, never edited.**
  `<releases>/<tag>/` holds `daimon-gateway`, the `teledaimon` link, `adapters/`,
  `scripts/`, `dashboard/` and `deploy/` from the tag (`git archive`), the rendered
  `gateway.toml`/`teledaimon.toml`, the host's carried files, `release.json`
  (tag, commit, binary SHA-256, toolchain) and `receipts/`. A directory that does
  not match its `release.json` is refused, never repaired in place.
- **`current` and `previous`** are symlinks in `<releases>`. They change only
  after a deploy passes its watch window. systemd units name concrete release
  paths, so `/proc/<pid>/exe` always shows the release that is serving.
- **Host profile templates.** `~/.config/daimon-deploy/gateway/gateway.toml.in`
  is the Gateway profile with `@RELEASE@` where a release path goes. Files under
  `gateway/carry/` (for example `claude-owner-profile.json` and
  `teledaimon.toml`) are copied into each release with the same substitution.
  `daimon-deploy gateway adopt` creates both from the serving profile. It prints
  any path that still points outside the release root. The DMK recall bindings
  of the being's harness bodies are carried files too (`agy-dmk.json`,
  `codex-dmk.json`, `claude-dmk.json`): every release has them, and new-core
  topics name them through `current/` ([DMK of a
  topic](core-rewrite-entry.md#dmk-of-a-topic-one-body-per-harness)).
- **Copies outside the release.** A profile path outside the release that names
  a file the release ships (for example another directory's
  `scripts/matrix_operator.py`) serves that copy instead of the tag. The build logs
  a warning for each one and records it in `release.json` under
  `outside_release_copies`; `daimon-deploy status` reads the serving profile and
  lists them too, with `equal` telling whether the bytes match the release's file.
  Point those lines at `@RELEASE@` in the host template.
- **Everything DaimonApp runs comes from the release.** The profile template names
  every DaimonApp file through `@RELEASE@`: the worker adapters (Claude, ACP,
  Qwen, MiniMax, Muse, Antigravity), `scripts/matrix_operator.py` for every
  transport, and `scripts/resident_worker.py` as the resident broker. Worker
  profiles are carried files. A release needs no worker selector of its own
  (`selected_worker.py`): the tag is the pinned worker release. Native harness
  installs (Node, a Python virtual environment, a vendor CLI, a local model) are
  not built from the tag; the host keeps them in one runtimes directory, never in
  qualification or scratch directories. `adopt` lists any path that still
  points into a qualification directory.
- **One build output.** One detached build worktree and one Cargo target directory
  are reused for every release. The build checks free space against the host floor
  (15 % or 100 GB, whichever is smaller) before it starts.

## Deploy

```sh
daimon-deploy gateway tag --push                       # next gateway-YYYY.MM.DD.N at origin/master
daimon-deploy gateway build --tag gateway-2026.12.06.1  # build + render + preflight; no runtime change
daimon-deploy gateway deploy --tag gateway-2026.12.06.1 --dry-run
daimon-deploy gateway deploy --tag gateway-2026.12.06.1 --launch
daimon-deploy teledaimon deploy --launch                # TeleDaimon onto the current release
daimon-deploy status                                    # what serves, from which tag, what rolls back
```

`--launch` re-runs the command as a transient user unit
(`daimon-deploy-<component>-<action>-<time>`). Its restart then cannot kill the
tool. The tool refuses to run inside the Gateway's own cgroup (exit 64).

A Gateway deploy runs these steps in order:

1. **Build or verify** the release. Preflight the candidate and the rollback with
   `daimon-gateway --preflight` and print the selector's resident readiness.
2. **Lock.** Take the component lock (`<releases>/.deploy.lock`, shared by Gateway and
   TeleDaimon on a host) and any configured `legacy_locks` (empty once the old
   scripts are retired). Write
   `operator.json` with who deploys, the PID, the cgroup and the action. A second
   operator gets exit 73 and the holder's record.
3. **Pause admission.** Arm the Gateway's timed rollout fence
   (`daimon-gateway --control PROFILE rollout begin ID SECONDS`, the drain plus five
   minutes, at most 30). While it is armed, new turns of every harness wait: the
   Gateway retains each new original as deferred (never rejected, never lost) and
   steering into an already running turn continues. The successor admits the
   deferred originals when it starts; if the deploy stops before selecting, the
   tool cancels the fence and the same Gateway admits them; if the fence expires,
   the Gateway admits them by itself. A serving binary without the timed fence
   refuses the request and the deploy drains without a pause.
4. **Drain.** Wait at most `drain_minutes` (default 10) for a quiet Gateway: two
   samples with no unresident portable turn, no Codex turn without a native turn,
   no pending goal dispatch and no queued Telegram instruction. A Claude console
   that holds a Gateway turn counts as recoverable. If work is still running at
   the bound, the deploy goes ahead as a recorded cut. This follows Nicolás's
   2026-12-05 decision (deploy promptly, with cut and recovery when needed).
   Originals held by the pause do not count as busy.
5. **Snapshot** the running and queued turns and in-flight instructions
   (`receipts/cut-snapshot.json`).
6. **Select** through the release's rolling selector
   (`deploy/daimon-deploy/select.py --roll BINARY PROFILE SHA256 --fence ID`).
   The selector adopts the deploy's admission pause (or arms its own short fence),
   CAS-replaces its one selector drop-in (`selector_dropin`; it names only
   `ExecStart`), restarts only the Gateway (the owner socket stays held by
   systemd) and verifies the exact binary and profile, the owner socket, the
   TeleDaimon adapter identity, the coordination graph, Alerts, resident worker
   adoption, Codex turn continuity, a fresh Activity readback and unchanged
   protected PIDs. If verification fails, the selector restores the exact previous
   drop-in and the predecessor (exit 70). The failed candidate has 15 s to end
   after SIGTERM; then its main process, and nothing else, is killed. Resident
   workers run in their own units and stay. A normal roll keeps the unit's own
   stop time (`TimeoutStopSec`). Its receipt is
   `<release>/rolling-selection-receipt.json`. The tool then checks that
   `/proc/<pid>/exe` is the release binary.
7. **Recover** cut work (`cut_recovery.py recover`). An instruction known to be
   unsent is re-admitted to the same session. An uncertain instruction is
   recorded and never replayed. Each affected Claude session gets one attributed
   continuity note.
8. **Canary and watch.** Right after selection the canary sends ONE synthetic
   original and waits for its visible reply (see [Canary](#canary)). Then the
   watch runs for `watch_minutes` (default 10): every 30 s, same MainPID on the
   release binary, an owner-control reply (tried up to three times, two seconds
   apart, because the owner socket drops a fifth concurrent connection),
   unchanged protected PIDs and no repeated worker or console start failures in
   the journal. At the end of the
   watch the canary runs once more. PID, socket, owner control and login stay
   diagnostics; the canary is the end-to-end proof. If the canary or any probe
   fails, the previous release is selected the same way, recovery runs again and
   the canary is recorded on the rollback too (exit 71). A refused rollback
   selection is tried again up to three times, 20 s apart (the selector restores
   its predecessor after each failed attempt). If every attempt fails, the exit
   is 72: `current` and `previous` are set to name the release that still
   serves and the rollback target, so `daimon-deploy gateway rollback --launch`
   can retry at once; inspect the selector receipt.
9. **Switch links.** `previous` becomes the release that was serving and `current`
   becomes the new one. Every Claude console adapter link (`<consoles>/<topic>/adapter`)
   that names a release is pointed at the new release's `adapters/claude`, as the
   console worker does at a Gateway turn; a console idle since an earlier rollout
   otherwise keeps that release's hooks. A manual rollback points them at the
   release it selects.
10. **Account-switch rehearsal** (read-only). The release's own
   `adapters/claude/account-pool.py report <pool> --verify` reads the live Claude
   account pool and verifies every slot's login. The result
   (`switch_ready`, `no_switch_target`, `failover_off` or `pool_code_failed`) goes to
   `receipts/account-switch-rehearsal.json` with slot names only, never accounts.
   No session moves.
11. **GC.** Remove every release directory except `current`, `previous` and any
    release something running still names: a process's exe, cwd, argv,
    environment, memory maps or open fds (for example a console forwarder); a
    small config file (regular, at most 1 MiB) named in a process's argv or
    environment, such as a JSON or TOML whose `provider_source` points into a
    release; or a loaded systemd unit, system or the user's (ExecStart,
    WorkingDirectory, Environment, its unit file and drop-ins and the small files
    those name, such as `EnvironmentFile=`); or a Claude console adapter link
    (its hooks run from there). Anything unreadable adds nothing;
    if the file budget runs out, every release is kept. Small text evidence (receipts, logs, `release.json`) is kept in
    `<releases>/retired/<tag>-evidence.tar.gz`.
12. **History.** Append one line to `<releases>/history.jsonl`. A detached follow-up
    (`cut_recovery.py verify`) records each cut session's next turn.

`daimon-deploy gateway rollback --launch` selects `previous` through the same
selector, watches it and swaps the links.

It refuses, before it changes anything, when a DMK binding in use was converted
by DMK v4 (which converts them in place) or it cannot be told: with a release
that reads only the earlier ones, those turns would end with no answer. It looks
at the bindings of each profile that a `worker_command` of the `gateway.toml` of
`previous` names, and only at their schema. That configuration, a profile or a
binding that is there and cannot be read, or cannot be looked at, refuses too,
with the file and the reason, never what it holds. A binding that does not exist
does not refuse: no release serves it, the present one neither; it is said in
the output. It does not ask which schemas `previous` reads: to a release that
reads both names, `--force` is safe. A topic on the
[Code Mode worker](../adapters/claude/README.md#code-mode-terminal-adapter-candidate)
keeps its session only while its own profile stays byte for byte. To an earlier release the order back is
`step3 --back` of the host script of the DMK change, this rollback, then
`gateway --back`. `--force` goes back anyway. The automatic rollback of a deploy
does not ask: a Gateway that does not serve is worse.

It also works when the serving Gateway hangs. If that Gateway answers nothing for
30 s (silence, or only `busy`), no fence is asked of it, and it has the same 15 s
to end before its main process is killed (`predecessor_silent` and
`predecessor_killed` in the receipt). A running portable turn without a resident
binding still refuses the rollback.

TeleDaimon (`daimon-deploy teledaimon deploy [--tag T]`, default: the current
Gateway release) writes one owned drop-in that sorts last, compare-and-swap. It
restarts only TeleDaimon and checks that the new process runs the release binary
as `teledaimon`, that the Gateway PID did not change and that owner control answers.
It watches for `watch_minutes` (default 3). On any failure it restores the
previous selection and restarts TeleDaimon onto the previous binary. The receipt
is `receipts/teledaimon-<time>.json`.

## Canary

The canary proves that one original reaches a visible reply on the selected
release. It is configured per host in `daimon-deploy.toml`:

```toml
[gateway.canary]
target = "Canary"          # an Interaction target whose worker costs no model quota
timeout_seconds = 120      # per canary run
require_publication = false  # true: also require the Telegram topic publication
```

The tool submits `#<target> canary-<nonce>` through owner control
(`input submit` with the explicit selector, so no integrating model turn runs),
then polls the Gateway's own `input delivery` status and the newest page of the
conversation presentation. It passes when incorporation is `verified` and a
`worker_result` carrying the nonce is visible (and, with
`require_publication`, the delivery is `published`). Each run writes
`receipts/canary-<phase>.json` (`after_selection`, `end_of_watch`,
`after_rollback`, `teledaimon`) with the original, instruction, states and
seconds. The canary original and its reply stay in the paired human's
conversation record (the DaimonApp conversation). The original is submitted with
the client surface `deploy-canary`: it is not the human speaking, so the Gateway
never echoes it to Telegram as "You · app", and a deploy sends no Telegram
notification to the human. A release without that surface (for example a
rollback target) refuses the field before capturing anything; the tool then
submits the same original without it and records `client_surface: unsupported`.
The owner socket serves four connections at a time and drops an extra one
unread (the client sees a broken pipe). The canary retries such a drop a few
times, one second apart, and records `control_retries`; each retry sends the
same original ID, which the Gateway captures only once. On 2026-12-08 the
end-of-watch canary hit this drop and rolled back an otherwise healthy release.
A submit the Gateway refuses (right after a selection the conversation binding or
admission can still be settling) is retried with a fresh binding every two
seconds until `timeout_seconds`. The receipt keeps `submit_refusals` and the
Gateway's own refusal text (`last_refusal`, the JSON error the control command
prints on stdout).
While Claude serves the general conversation, the Gateway sends every original to the general's Claude route, which
only the paired human reaches. The canary's original (client surface
`deploy-canary` with an explicit `#<target>` selector) keeps the ordinary
selector route instead. Before that, on 2026-12-08, every canary was refused
with "Claude requires the paired Interaction actor" while Codex was exhausted,
including against the serving release. A release from before this change still
refuses the canary in that state.

A route that costs no quota: give one Interaction target its own harness slot
that the host does not use for real work and point that slot at the release's
echo worker, for example:

```toml
[[interaction.targets]]
name = "Canary"
topic_id = 4242                      # a topic reserved for the canary
harness = "minimax"

[interaction.minimax_foreground]
worker_command = ["/usr/bin/python3", "-B", "@RELEASE@/deploy/daimon-deploy/canary_worker.py"]
interaction_direct = true
[interaction.minimax_foreground.transport]
# the host's existing body-status command and source, as for the other foreground slots
```

`canary_worker.py` answers each original with its nonce; it reads nothing else
and opens no connection. On a MiniMax or Qwen slot it continues the session
the Gateway offers; on a Goose slot without `goose_topic_store_id` (the
configuration the parity soak checks) nothing is offered and every canary opens
a fresh native session. The Gateway does not fence such a non-resuming worker on
the topic's earlier session, so every canary on that topic is taken, not only
the first. Releases before this change refused the second and every later canary
on a storeless Goose slot at exposure: the instruction stayed `retained_unsent`
with `adapter_preparation_failed` and the log showed "Unconfirmed native worker
frame". Where no free slot exists, the cheapest existing route
can be named instead (it then costs that route's quota per canary).

On a host whose old engine is switched off (`[engine_flag] old_engine_off`,
docs/core-rewrite-entry.md) that route has no worker to run. Give the target's
Topic to the new core instead, with its own production entry
([docs/core-rewrite-entry.md](core-rewrite-entry.md)) on the reference adapter:
`"adapter": {"program": ".../daimon-reference-adapter", "profile": "canary",
"args": []}` and `"harness": "reference"`. It calls no model and no
network, and answers the nonce, or one explanation to anyone else. The target
stays in `[[interaction.targets]]`, with no harness of its own. A Topic that
already ran the echo moves like any other (docs/core-rewrite-entry.md), at its
person's next message, with a model whose adapter has that profile: the gate
reads in the slot's command that it never had an MCP server. The tool needs
no other setting: an `integrator_answer` carrying the nonce verifies the way
through the Gateway's door, the flag journal, the entry and back to the app,
and the receipt says `served_by: new_core`. That answer is shown in the app
only, so `require_publication` fails such a target.
`tests/core_journeys/j_shutdown.py` (row C) runs this tool against it.

Without `[gateway.canary]` every receipt says `not_configured`. That is never
counted as a pass: the deploy goes on with the watch alone and records
`canary: not_configured` in its result and `history.jsonl`. A failed canary
is a rollback reason. `daimon-deploy gateway canary` runs it once against the
serving Gateway. TeleDaimon deploys run it after their watch too.

`scripts/parity_soak.py` checks this canary end to end against an isolated
Gateway on every smoke run (see [docs/parity-soak.md](parity-soak.md)).

## The core

The Daimon core has releases of its own (`core-COMMIT8`) in a folder where `current` names
the one that serves ([One pointer](core-rewrite-entry.md)). One module,
`deploy/daimon-deploy/core_release.py`, packs them, checks them and puts them there, on the
pool host and inside every fleet body. `[core]` in the host configuration names the folder
(`releases`), where the packages are kept (`packages`), and the build's worktree and output.

- `core build --commit COMMIT|TAG [--reviewed HEAD]` makes `<packages>/core-COMMIT8.tgz` and
  its digest. It refuses a commit that is not on the default branch, does not hold what
  serves here, or has no whole green run (`scripts/v1_acceptance.py --release`), and programs
  that do not say that commit. With `--reviewed` the tree has to be that of the reviewed
  head; `--force` goes on after the difference was read. These conditions hold for a package
  that is there already too. `--only-build` builds while the commit's run goes on, and packs
  nothing.
- The package has only what comes of the commit, read from git and not from a disk: the files
  of `scripts/topic/release-files.txt`, those that `core_release.py` names, the programs, the
  acceptance record and `release.sha256`. The folders of the host that builds are given other
  names in the programs (`/builder`, `/source`, `/target`), and a program that still has one
  is not packed.
- What a body has of its own, `seed/` and `runtime/`, is never packed. It is in one place,
  `<releases>/own/`, and `seed` and `runtime` of every release are links to it: what is put or
  changed there is the same for the release that serves, the next one and those before. The
  first install moves there what the serving release has, each folder in one act, so that
  whoever reads it finds it at every moment. Of the older releases it adds the files that
  were missing there and keeps their folders in `own/before/`. The digests of these files leave
  `release.sha256`, as they are not of the release.
- `core install --commit COMMIT|TAG` checks the digest, every file, the record and the
  commit of the programs, and puts the release beside the others. What serves stays. It says
  when a file is missing that a live Topic, its units or its lists of servers name. In a fleet
  body that is looked at again before the Gateway changes and when the core is chosen, in both
  directions.
- What serves is chosen as before: `daimon-release use core-COMMIT8`. The way back is the
  same act with the release before.

Both are done by the user whose Topics follow the folder, and refuse root. They move no
conversation, write no entry and start no unit.

A release of the pool host is, in this order: `gateway tag`, `gateway build`, `core build`,
`core install`, `gateway deploy`, `teledaimon deploy`, `daimon-release use`. The fleet
follows when it is told to: `fleet update`.

## Fleet propagation

Every release the pool host serves is for every fleet body (Nicolás, 2026-12-13). Looking and
updating are different acts, and a body changes only when it is named, or when its own entry
says that it need not be.
`daimon-deploy fleet` reads `[fleet]` and its `[[fleet.bodies]]` from the host
configuration: one entry per body with its maintenance route (`command`, a prefix
that runs a command as root inside the body, optionally through `ssh`), its units,
journal, backups and per-body checks. Placement and routes come from the
infrastructure capability map and resource records, never from a historical label.

- `fleet status`: read-only; the tag each body serves (Gateway binary and App
  working directory) against the pool host's serving tag.
- `fleet check`: reads every body and publishes or resolves its alert. It updates none.
  `daimon-deploy-fleet.service` (a oneshot of the current release's `daimon_deploy.py fleet
  check`) runs it, started by a timer. `gateway deploy` starts nothing in the fleet.
- `fleet update --body NAME [--force]`, `--all` or `--automatic`: the bodies that are behind
  are updated in configuration order, each one verified. `--automatic` is those whose own
  entry has `automatic = true`; without that key a body is never updated without being named.
  To have it done by itself, a timer runs `fleet update --automatic`. Without one of the three
  the act is refused, and so is a `--tag` that this host does not serve. Updates wait for a
  verified pool-host canary of that tag (`require_canary`, default true). `--force` retries a
  body whose update of this tag failed, or that went back.
- `fleet rollback --body NAME`: the Gateway and the core that the body served before its
  last update, again; also when it had no core selected. It takes the steps of an update with
  the releases that are still in the body, so what was configured since stays. It changes
  programs: the journal and what the Topics wrote stay as they are, and that the older version
  reads it is not guaranteed. Outcome `went_back`, or `stayed` when the one before did not
  serve and the body goes on in the one it had. Updates of that tag halt, as after a failure.
- `--dry-run` with `update` or `rollback` reads the bodies and says what would be done; it
  changes and publishes nothing. An act refuses every option that it does not use.
- The exit code is 0 only when every body that was named is where it was asked to be. The
  result says of each one the Gateway and the core that were seen in it after the act.
- Drift: `fleet status` and `fleet check` also report what a fleet update does not
  carry: live configuration naming another release, hand-installed copies of files
  the serving release ships, and console adapter links off the serving release
  (`drift_ignore` lists deliberate pins). Each drifting body has one warning
  incident until it is cleared. Oliva drifted this way (2026-12-13): relocation-time
  hand installs that no update route ever touched.
- `hold = "reason"` in a body's `[[fleet.bodies]]` entry keeps it from being updated
  (for example during that body's own maintenance). It is still read and its
  lag stays alerted (outcome `held`); `fleet update --body NAME --force` reaches
  it explicitly.

A body update (`fleet_body.py`, streamed with the release package through the
route) is the 2026-12-10 receiving procedure made release-agnostic: stage the
immutable release and `-conversation` directories (manifests verified in the
body), wait for zero non-terminal turns (busy is a deferral with nothing
changed), back up every live file naming the serving release plus the Gateway
and console configuration, console adapter links and journal, rewrite only that
tag in those files and repoint the adapter links, run the candidate's
`--preflight`, worker and console profile checks (a failure restores before any
restart), restart the Gateway once, then verify: serving tag and binary sha256,
App working directory, units, health, owner-control status reads
(`heartbeat status`, `input workspace`) and the body's `verify` checks
(`workspace_harness`, `matrix_members`, `create_harness`). A failed
verification restores the backup and restarts the previous release.

A body with `core_releases` in its entry takes the core too; without it nothing of the core
is sent. The Gateway and the core are of one commit: while the package of that core is not
on the pool host the body is not updated (`core_missing`). The package travels in the kit
with its digest. The body's own user installs it before the Gateway is touched, and uses it
once the new Gateway passed its checks. In a body with no Topic on the core, nothing reads
what was installed.

**The two halves go together.** An update and a rollback are one operation between two ends,
each a Gateway and a core, or that no core is selected. `/root/fleet-operation.json` in the
body says both ends, the direction and the step before anything changes. It is done when both
halves are seen at the new end. If one refuses, the other is put back and the outcome says why
(`core_failed`, `rolled_back`, `prep_failed`). If that cannot be, or if it is cut, the operation is `pending`
and says what serves. The next `fleet update --body NAME` goes on with it, whatever serves by
then; `fleet rollback --body NAME` takes both halves to what served before it. No store is deleted.

**What is asked is kept before it is sent.** While the fleet has no answer (`unknown`), it
asks for nothing new: the next reading of the body tells how the operation ended. A
body that went back is not updated again to that tag because its answer was lost.

Profiles,
identities, goals and journals are otherwise untouched; no input is sent or
replayed and no global Stop is involved.

A body whose update of a tag failed (`rolled_back`, `prep_failed`, `core_failed`, `pending`),
that went back or that did not answer halts the updates of that tag for the remaining bodies
until an operator runs `fleet update --body NAME --force`. Each body behind or failing
has one Daimon Alerts incident through the existing producer binding
(`[fleet] alerts`, as `loop-guard-alerts.py`): `observation_stale` after
`behind_grace_minutes`, `observation_unreadable` when the route fails,
`service_unavailable` (error) after a rolled-back update and
`worker_stopped` (critical) when it is pending and no Gateway serves. The incident is resolved
when a later pass reads the serving tag on that body. Receipts:
`<state_dir>/receipts/<tag>/<body>.json` and `/root/fleet-operation.json` in
the body; history lines carry `"component": "fleet"`.

## Hot fixes and drift

A release directory is never edited. An adapter-only fix ships as a new tag and a
normal deploy: the drain, the watch and the rollback make that a short operation.
If a file is hot-applied anyway, `daimon-deploy status` reports it. Under
`drift_from_tag` it lists every release file that differs from the tag (changed,
added or missing), and `binary_matches_release` checks the serving binary. The
next tagged deploy clears the drift.

## Drop-ins

`daimon-deploy <component> tidy [--apply]` archives drop-ins that only set
`ExecStart` and are overridden by a later loaded one. It also archives inert
`.rollback`/`.suspended` leftovers. Archived files go to
`~/.config/daimon-deploy/retired-dropins/<unit>/<time>/`. The tool reloads systemd and
checks that the effective ExecStart did not change. If it changed, the files are
restored. No service restarts.

## Exit codes

0 success; 2 precondition refused; 64 inside the Gateway cgroup; 70 selection
failed and the predecessor was retained; 71 rolled back after a failed probe; 72
every rollback selection attempt failed (links name what serves); 73 locked by another operator; 74 the serving binary
changed while draining.

## Retired

The per-selection `deploy.sh`, `quiet.py` and `watch.py` copies, the host-only
`select.py` and its `maintenance.env`, and the `.gateway-roll.lock` coordinator are
retired. Their files are archived on the host, not executed. A Gateway selection
that does not come from daimon-deploy is a drift that `status` shows.

## Not yet covered

- A resident worker or Claude console started by an earlier release keeps the
  broker or forwarder it was started with until it ends (resident workers end
  within 24 hours). New ones start from the serving release.
- Activity, the dashboard, the Matrix SDK, Cluster runtimes, DMK, Skills and alerts
  get their own manifests later (architecture review stage 1 is Gateway and
  TeleDaimon only).
