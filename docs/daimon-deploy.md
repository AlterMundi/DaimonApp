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

## Two commands

One for the Gateway and one for the core of a body of the fleet, each usable alone and each
with its way back. `deploy/daimon-deploy/fleet_body.py` does them inside the body.

```sh
daimon-deploy gateway deploy --tag TAG --body NAME       # it goes in, serves and is verified
daimon-deploy gateway rollback --body NAME               # to the one before that worked
daimon-deploy core install --commit COMMIT --body NAME   # beside the others; what serves stays
daimon-deploy core use --commit COMMIT|--none --body NAME  # the way back is the same act
daimon-deploy core status --body NAME                    # what serves, and how many Topics run each release
```

**The rule.** A core that is later than its Gateway is the one state that is forbidden. Up: the
Gateway and then the core. Down: the core and then the Gateway. Nothing is undone: a change that
is cut leaves an allowed state, and the same act again gets to its end.

**Where it works.** Only where every release that is installed knows that rule, by a mark in its
own data: `scripts/topic/core-rule`, which packaging takes from the release's commit. The mark is
looked for in every release in the folder of the cores, whatever its name, in the Gateways that
serve or that the links name, and in the one that is asked for. With one that has no mark, or none
that can be read, every act is refused and names it, and no byte changes. Nothing is converted, and
nothing lives beside releases from before. The Gateway that served before the first act may lack it
while that body has no core: it can come back only if the first one does not serve.

**How the rule holds.**

- `<releases>/lowest`, a link among the releases of the Gateway, is never later than a Gateway that
  runs or can start in that body. Going down it goes first; going up, last.
- A Gateway release has a list of the cores that it carries, `holds`: its commit and those before.
  `daimon-release use`, also typed by hand, refuses a core that `lowest` does not carry, and
  `start-topic` starts none, the one that opened there before included. What cannot be read is not known, and
  then none is chosen or started.
- `<cores>/gateway`, the link to the releases of the Gateway by which both judge, is made before the
  first core goes in: there is no command to choose in that body that is not bound to its Gateway.
- With `lowest` down, and before the Gateway goes down, what serves and what each Topic runs is
  looked at. One that is later, or one Topic that does not say what it runs, refuses it, with the names.
- One act at a time: `<releases>/.serve.lock`, and `use.lock` of `daimon-release` while the Gateway changes.
- The one Gateway that comes back by itself is the one that worked, in the place of one that does not serve.

**What whoever runs the machine writes once.** In a body the unit, the profiles and the console
adapter links name the link `<releases>/serving` (and `/var/lib/daimon-app/serving-conversation`)
and no release. The installer does not write those files. While one of them names a release, every
act is refused and shows each line as it is to be written, with its file and number, and the `ln`
and `systemctl` commands that are missing. After that only the link changes.

```sh
daimon-deploy fleet status    # `refuses` of a body has those lines; read only
```

A change of the Gateway: rest is waited for (`gate_minutes`; busy is a deferral with nothing
changed); the release's `--preflight`, worker and console profile checks run on copies of the
profiles; the journal is copied for a person, and never put back by the tool; the links move; the Gateway
restarts once; and it is verified: serving tag and binary sha256, App working directory, units,
health, owner-control reads (`heartbeat status`, `input workspace`) and the body's `verify` checks
(`workspace_harness`, `matrix_members`, `create_harness`). Then `current` names it. What it changes is programs: that
an earlier version reads what a later one wrote is not guaranteed.

**The core** has releases of its own (`core-COMMIT8`) in the folder that `core_releases` names in
the entry of the body, where `current` names the one that serves ([One pointer](core-rewrite-entry.md#one-pointer)).
`core build --commit COMMIT` makes `<packages>/core-COMMIT8.tgz` and its digest on this host, of a
commit of the default branch whose whole run is green (`scripts/v1_acceptance.py --release`). It has
only what comes of the commit, read from git, and its programs. `seed/` and `runtime/` are of each
body, in `<cores>/own/`, and every release has links to them. `core install` checks the digest, every
file, the acceptance and the commit of the programs. These acts are done by the user whose Topics
follow the folder, and refuse root. They move no conversation, write no entry and start no unit; with
no Topic on the core, nothing reads what is installed.

### This host

The core of the pool host is **not** installed by this tool, and here the rule is not held yet: it has
releases from before the rule. It goes on with its present way, step 5b of
[the switch-on runbook](runbooks/core-rewrite-switch-on.md), and `core install` and `core use` without
`--body` are refused. Responsible: #Rewrite. That way is retired when no release from before the rule is left on this
host, which is also needed before the global Stop is turned on there. The first version after that brings
this host under the same two commands.

## Fleet propagation

Every release the pool host serves is for every fleet body (Nicolás, 2026-12-13). Looking and
updating are different acts: a body changes only by one of the [two commands](#two-commands)
with its name. No timer updates a body, and there is no act for all of them.
`daimon-deploy fleet` reads `[fleet]` and its `[[fleet.bodies]]` from the host
configuration (never in the repository): each body's root route (`command`,
optionally through `ssh`), units, journal, health URL and expected checks. A host
without `[[fleet.bodies]]` has no fleet.

- `fleet status`: read-only; what each body serves against what this host serves, the last one
  that worked there, whether a change was cut, and why an act would be refused.
- `fleet check`: reads every body and publishes or resolves its alert. It changes none.
  `daimon-deploy-fleet.service` (a oneshot of the current release's `daimon_deploy.py fleet
  check`) runs it, started by a timer. The exit code is 1 when a body was cut, is down or does
  not answer.
- `gateway deploy --body NAME` takes a release that this host built and whose canary passed here
  (`require_canary`, default true), and refuses a body with a `hold = "reason"`; `--force` is
  for whoever knows of either. `--dry-run` reads the body and changes nothing.
- The exit code of an act in a body is that of the body: 0 done, 2 refused with nothing changed,
  71 it did not serve and the one that worked is back, 72 none serves, 75 it did not come to rest.
  A lost answer is `unknown`, with what the body has now; nothing of it is kept here, and the
  same act again goes on.
- Drift: `fleet status` and `fleet check` also report what a change of the Gateway does not
  carry: live configuration naming another release, hand-installed copies of files
  the serving release ships, and console adapter links off the serving release
  (`drift_ignore` lists deliberate pins). Each drifting body has one warning
  incident until it is cleared. Oliva drifted this way (2026-12-13): relocation-time
  hand installs that no update route ever touched.

Each body that is behind, cut, down or not reached has one Daimon Alerts incident through the
existing producer binding (`[fleet] alerts`, as `loop-guard-alerts.py`) until it is updated:
`observation_stale` after `behind_grace_minutes`, `observation_unreadable` when the route fails,
`service_unavailable` (error) when a change was cut and `worker_stopped` (critical) when no Gateway
runs. Receipts: `<state_dir>/receipts/<body>/`; history lines carry `"component": "fleet"`.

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

0 success; 1 `fleet check`: a body needs somebody; 2 precondition refused; 64 inside the Gateway cgroup; 70 selection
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
