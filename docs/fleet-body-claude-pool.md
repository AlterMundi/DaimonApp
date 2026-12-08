# Moving a daimon body to the fleet release and the Claude pool

This runbook brings one daimon body to the same component versions as the
reference body and serves all of its conversations through Claude Code Mode,
with a Claude account pool (round robin with failover). Apply it to one body at
a time. Verify each body with `scripts/fleet_body_check.py` before you start
the next one.

The body's topic workspaces (one folder per topic) are covered in
[topic-workspace-migration.md](topic-workspace-migration.md). The per-body pass
is this runbook, then that one. The same check script verifies both.

## Target

The fleet target is what the reference body serves at the time of the pass.
Read it there and do not copy it from an older record:

- the Gateway release (`daimon-deploy status`: tag, commit, binary SHA-256);
- the Claude Code version (`cliVersion` in the reference owner profile);
- the Claude Agent SDK runtime named by `sdk`;
- the Matrix SDK and Cluster code each body runs, from the private operations
  record. Signed authority and wire-contract changes follow the Matrix
  receiver-compatible rollout runbook, not this one.

Every conversation of the body runs on Claude:

- each topic target has `harness = "claude"`, and the general conversation has
  `general_harness = "claude"`;
- there is no cross-provider fallback: set
  `[interaction.provider_fallback] enabled = false`;
- no console profile pins a seat. Every profile names the body's
  `accountPoolFile`. The broker picks the slot and moves a session when its
  slot is limited.

Topics the owner deliberately keeps on another harness are listed with
`--keep` in the check. They are an explicit decision, never a default.

## Pool access for a body

A pool slot is a private `CLAUDE_CONFIG_DIR` holding one Claude login (see
[claude-credential-pool.md](claude-credential-pool.md)). Credentials never leave
their directory, and the broker runs Claude Code locally with that directory.
A body therefore cannot use slots on another host or VM. Its workspace, tools
and MCP servers live in its own machine. The following were rejected:

- remote execution on the pool host (the workspace and tools are elsewhere);
- sharing slot directories into a VM (this mixes transcripts between beings);
- handing out access tokens (this exports credential material).

**Each body runs its own pool** with the release's `account-pool.py`. It has a
private pool file and `rotation.sqlite3` in the service user's state directory.
Every slot directory is created in place on that body (`prepare-slot`) and
logged in once there, so a fresh login is made and nothing is copied. The same
team seats can serve several bodies.

Each broker reads the provider's utilization for a seat whenever it observes
it. Brokers do not share their local limit records, so a body can select a seat
that another body just saw refused. The first turn's refusal then excludes the
seat until its reset, and the session moves.

### Logging a seat in on a body

claude.ai shows a human challenge to automated browsers, so **a person completes
the browser step**. Never try to solve or bypass it. On the body, as the service
user, in a private terminal multiplexer pane:

```sh
python3 -B "$release/adapters/claude/account-pool.py" prepare-slot "$pool" "$slot"   # once the pool file exists
BROWSER=echo CLAUDE_CONFIG_DIR="$slot_config" "$claude" auth login --claudeai --email "$seat"
```

1. The command prints a sign-in URL and waits at `Paste code here`.
2. The person opens the URL, signs in as that seat and authorizes.
3. The page shows a one-time code. The person returns it through a
   purpose-bound secure drop, and it is pasted into the pane without being
   printed (see [claude-credential-pool.md](claude-credential-pool.md#adding-a-plan)).

Then, for each slot:

```sh
CLAUDE_CONFIG_DIR="$slot_config" "$claude" auth status >/dev/null && echo logged-in
python3 -B "$release/adapters/claude/account-pool.py" enroll "$pool" "$slot" "$slot_config"
```

- **First slot.** `load_pool` needs at least one account, so the first slot's
  entry is written by hand: `slot`, `email` from `auth status`, and
  `configurationDirectory`. Write it to a `0600` pool file with `binary`,
  `stateDirectory` and `"failover": true`. Later slots use `prepare-slot`
  and `enroll`.
- **Canonical profile.** Seed it once from a clean slot
  (`sync-profile "$pool" --seed "$slot_config"`), then run `sync-profile`.
  Never seed it from, or enroll, the user's interactive `~/.claude`.
  `sync-profile` rewrites settings and quarantines local instructions,
  agents and skills in every enrolled slot.
- **Drain dates.** Copy a seat's drain and expiry dates into every body's pool.

## Preconditions (all must hold before the cutover)

1. Free disk on the body above the floor (15 % or 100 GB, whichever is smaller).
2. At least two usable slots with valid logins:
   `fleet_body_check.py --verify-logins`, checks `pool` and `pool_logins`.
3. Lingering is enabled for the service user (`loginctl enable-linger USER`),
   because resident consoles start with `systemd-run --user`. The Gateway unit
   must also carry `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` for that
   user.
4. Staged on the body, from the tag only, never another host's rendered
   profiles:
   - the release directory;
   - the Claude Code binary of the target version;
   - the Agent SDK runtime.
5. Rendered profiles. Each must pass the check named below.
   - **Gateway TOML.** Start from the body's current one. Add
     `telegram.external_polling = true` and remove the bot token, which moves
     to TeleDaimon. Put the owner socket in its own `0700` directory. Add the
     interaction-direct `claude_foreground` with `--topic-models-v1` and
     `--session-selection-v1` and `resident_worker`, plus `identity_prompt`,
     `provider_fallback` disabled and `telegram.human_request_language`.
     Check: `daimon-gateway --preflight`.
   - **TeleDaimon TOML.** It carries the bot token file and the same owner
     socket.
   - **Claude owner profile.** Check: `gateway-worker.mjs --check-profile`.
     - `body` is the body's own Matrix body: being, embodiment, incarnation
       and manifest. Read them with `matrix_operator.py --body-status` over a
       binding whose observation grant answers `runtime.status`.
     - `matrixStatusCommand` runs that same read.
     - `accountPoolFile`, `cliVersion` and `sdk` as above.
     - `sharedSkillsDirectory` is the body's shared skills root.
     - `bodyGuidanceFile` is written for this being. Never reuse another
       being's.
     - `consoleDefault` names a template that carries `accountPoolFile`.
   - **Standing identity.** The being's own identity text, rendered with
     `standing_identity_render.py --check`. Claude Code does not read
     `AGENTS.md`, so the identity must reach it through `identity_prompt`.
     Read it back afterwards with `standing_identity_parity.py`.
6. Migration rehearsal on a copy of the journal (Python `sqlite3`
   `backup()`, not a file copy):
   - Start the candidate in a private network namespace
     (`unshare -n`, then `setpriv` to the service user) with scratch HOME and
     CODEX_HOME, the Codex binary disabled and the Matrix transport replaced.
     Remove the copy's `app_instance_lock` row first.
   - After it stops, compare the copy with the source:
     - table count against the reference schema;
     - sessions and turns counts unchanged;
     - every failed or uncertain input still in the same state;
     - no new `provider_fallbacks`, `general_quota_refusals` or
       `conversation_inputs` rows.
   - `topic_harness_migration.py inventory` on the migrated copy lists the
     topics, their goals and their uncertain inputs.

## Cutover

1. **Wait for a quiet moment.** No busy session and no running native turn.
2. **Stop the old Telegram listener.** Then take a `backup()` of the journal
   and copies of its `.files`, `.visual` and `.voice` directories.
3. **Select the release.** Use one drop-in that names `ExecStart` (binary and
   profile) and the user-bus environment. Add a TeleDaimon unit with
   `Restart=always`. Start the Gateway, then TeleDaimon.
4. **Verify the selector's checks by hand.** These are what
   `deploy/daimon-deploy/select.py` verifies on a host deploy:
   - the exact executable and profile;
   - the owner socket answers read-only `status`;
   - TeleDaimon readiness;
   - `coordination graph`;
   - the protected processes are unchanged (native app server, Matrix body,
     memory reader).
5. **Move each topic.** Topics are moved through
   [topic-harness-migration.md](topic-harness-migration.md): `plan` (with
   any slot; the profile keeps the pool), `apply`, then `activate` right
   before the restart that adopts the targets.
   - **Long topics.** A topic with more than 24 turns needs a fresh Observer
     card before `plan`. Refresh it through the owner's observe route while a
     model is available for it.
   - **Never replay** a failed or uncertain input.
   - **Goals.** Paused and blocked goals stay with their status on the
     archived thread.
6. **Move the general conversation** with `general_harness = "claude"`
   ([general-conversation-harness.md](general-conversation-harness.md)).
   - Follow the preconditions of
     [general-conversation-cutover.md](general-conversation-cutover.md):
     `integrator_claude_qualification.py`, an `entry-readiness` showing a
     quiescent general, the boot packet and a disposable rehearsal.
   - Choose the variant with the paired human and record it. In place keeps
     the retained Codex thread as the binding anchor. A fresh topic follows the
     cutover document.
   - Settle uncertain deliveries by evidence only.

Allowed owner-control verbs during the pass:

- **Through `daimon-gateway --control CONFIG`:**
  - `coordination graph`;
  - `topics continuity stage|status|withdraw`;
  - `topics workspace plan|prepare|commit|abort|status`;
  - `rollout begin|cancel`;
  - `observer observe #Topic`, for the Observer refresh of a long topic.
- **On the owner socket only:**
  - the read-only status;
  - `general deliveries`;
  - `general settle-uncertain DELIVERY_ID EVIDENCE`, with the evidence
    observed.

Never send `stop` or a bare `all` (a global Stop), and never use
`input submit` to manufacture a test.

## Verification

```sh
python3 -B "$release/scripts/fleet_body_check.py" --config "$gateway_toml" \
  --gateway-bin "$release/daimon-gateway" --expect-tag "$tag" --expect-claude "$version" \
  --unit "$gateway_unit" --teledaimon-unit "$teledaimon_unit" [--system] \
  --verify-logins --service-user "$user" [--keep TOPIC ...]
```

The script only reads, and it lists uncertain inputs as information. It exits
0 when every check passes.

- Run it as the pool's owner. With `--verify-logins`, the broker's report may
  create its own state file, and `claude auth status` may refresh a slot's
  login.
- `--only pool,pool_logins` checks a precondition on its own.
- The same script gives the baseline before the pass.

Then confirm on the real path:

- `--observe-status` of a topic names Code Mode and a pool slot;
- the being answers the next real message from its human on Claude;
- the identity readback matches the being.

Do not fabricate a human message. A scoped mailbox probe from another being is
an attributed agent message, and it is echoed to that human's general
conversation.

## Rollback

Before any seed is consumed:

1. Stop the Gateway and TeleDaimon.
2. Remove the drop-in and the TeleDaimon unit.
3. Start the old listener.

If the old binary refuses the migrated journal, restore the pre-cutover
`backup()`. First list from the new journal what arrived in between and report
it. Never replay it. TeleDaimon has already advanced the Telegram offset, so
those updates do not come back.

Before verification, `topic_harness_migration.py revert` withdraws a topic's
seed and console selection. Once a Claude turn has consumed the seed, recover
forward. The pool and lingering are additive and can stay.
