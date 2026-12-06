# daimon-deploy: production from releases

daimon-deploy is the one deploy tool for DaimonApp's running components. It
starts with the Gateway and TeleDaimon (the same binary, started as
`teledaimon`). It replaces hand-built selection directories,
per-release `deploy.sh`/`quiet.py`/`watch.py` copies and ExecStart drop-ins that
pile up. The tool lives in `deploy/daimon-deploy/` and uses only the Python
standard library. Every release carries its own copy of the tool.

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
  any path that still points outside the release root.
- **Copies outside the release.** A profile path outside the release that names
  a file the release ships (for example another directory's
  `scripts/matrix_operator.py`) serves that copy instead of the tag. The build logs
  a warning for each one and records it in `release.json` under
  `outside_release_copies`; `daimon-deploy status` reads the serving profile and
  lists them too, with `equal` telling whether the bytes match the release's file.
  Point those lines at `@RELEASE@` in the host template.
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
   TeleDaimon on a host) and every configured legacy coordinator lock. Write
   `operator.json` with who deploys, the PID, the cgroup and the action. A second
   operator gets exit 73 and the holder's record.
3. **Drain.** Wait at most `drain_minutes` (default 10) for a quiet Gateway: two
   samples with no unresident portable turn, no Codex turn without a native turn,
   no pending goal dispatch and no queued Telegram instruction. A Claude console
   that holds a Gateway turn counts as recoverable. If work is still running at
   the bound, the deploy goes ahead as a recorded cut. This follows Nicolás's
   2026-12-05 decision (deploy promptly, with cut and recovery when needed). The
   Gateway has no admission pause yet. Draining therefore bounds the wait and does
   not stop new turns.
4. **Snapshot** the running and queued turns and in-flight instructions
   (`receipts/cut-snapshot.json`).
5. **Select** through the host's supported rolling selector (`select.py --roll`).
   The selector arms the Gateway rollout fence, CAS-replaces its one selector
   drop-in, restarts only the Gateway (the owner socket stays held by systemd) and
   verifies adoption, Activity, TeleDaimon, Alerts and the protected PIDs. If
   verification fails, the selector restores the predecessor (exit 70). The tool
   then checks that `/proc/<pid>/exe` is the release binary.
6. **Recover** cut work (`cut_recovery.py recover`). An instruction known to be
   unsent is re-admitted to the same session. An uncertain instruction is
   recorded and never replayed. Each affected Claude session gets one attributed
   continuity note.
7. **Watch** for `watch_minutes` (default 10). Every 30 s, check: same MainPID on the
   release binary, an owner-control reply, unchanged protected PIDs and no repeated
   worker or console start failures in the journal. If any probe fails, the
   previous release is selected the same way and recovery runs again (exit 71).
   If that rollback selection fails, the exit is 72; inspect it by hand.
8. **Switch links.** `previous` becomes the release that was serving and `current`
   becomes the new one.
9. **Account-switch rehearsal** (read-only). The release's own
   `adapters/claude/account-pool.py report <pool> --verify` reads the live Claude
   account pool and verifies every slot's login. The result
   (`switch_ready`, `no_switch_target`, `failover_off` or `pool_code_failed`) goes to
   `receipts/account-switch-rehearsal.json` with slot names only, never accounts.
   No session moves.
10. **GC.** Remove every release directory except `current`, `previous` and any
    release a running process still names (exe, argv or cwd, for example a console
    forwarder). Small text evidence (receipts, logs, `release.json`) is kept in
    `<releases>/retired/<tag>-evidence.tar.gz`.
11. **History.** Append one line to `<releases>/history.jsonl`. A detached follow-up
    (`cut_recovery.py verify`) records each cut session's next turn.

`daimon-deploy gateway rollback --launch` selects `previous` through the same
selector, watches it and swaps the links.

TeleDaimon (`daimon-deploy teledaimon deploy [--tag T]`, default: the current
Gateway release) writes one owned drop-in that sorts last, compare-and-swap. It
restarts only TeleDaimon and checks that the new process runs the release binary
as `teledaimon`, that the Gateway PID did not change and that owner control answers.
It watches for `watch_minutes` (default 3). On any failure it restores the
previous selection and restarts TeleDaimon onto the previous binary. The receipt
is `receipts/teledaimon-<time>.json`.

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
rollback selection failed; 73 locked by another operator; 74 the serving binary
changed while draining.

## Not yet covered

- The rolling selector (`select.py`) and some worker installs (Qwen, MiniMax,
  Antigravity, the resident broker) are still host files outside this
  repository. `adopt` lists every path that still points there. Moving them into
  release-built artifacts is the next step.
- Drain bounds the wait but does not stop admission. A Gateway admission pause would
  let recoverable turns finish without new ones starting.
- Activity, the dashboard, the Matrix SDK, Cluster runtimes, DMK, Skills and alerts
  get their own manifests later (architecture review stage 1 is Gateway and
  TeleDaimon only).
