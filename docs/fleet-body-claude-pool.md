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
- the Conversation app (the release's `dashboard/` package), from the same
  release as the body's Gateway. An older app can send commands that a newer
  Gateway refuses: with the general conversation on Claude, the Gateway
  accepts a human's typed message only as `input submit-human` and refuses
  the older `input submit`, so nothing the human sends from the app arrives;
- the Matrix SDK and Cluster code each body runs, from the private operations
  record. Signed authority and wire-contract changes follow the Matrix
  receiver-compatible rollout runbook, not this one.

Every conversation of the body runs on Claude:

- each topic target has `harness = "claude"`, and the general conversation has
  `general_harness = "claude"`;
- every topic the human opens later starts on Claude too:
  `new_topic_harness = "claude"`
  ([interaction.md](interaction.md#default-harness-for-new-topics)). Without
  it a new topic (a Telegram forum topic, `/topic`, a controller creation)
  starts on Codex and has to be moved by hand;
- there is no cross-provider fallback: set
  `[interaction.provider_fallback] enabled = false`. Released Gateways turn
  the fallback on when the section is absent, and releases that removed the
  fallback ignore the key, so it is always kept;
- no console profile pins a seat. Every profile uses the shared pool: the
  broker picks the seat and moves a session when its seat is limited.

Topics the owner deliberately keeps on another harness are listed with
`--keep` in the check. They are an explicit decision, never a default.

## Pool access for a body

There is **one pool**: the account pool on the pool host holds every seat and
chooses the seat for every body, with the same round robin (headroom ranking)
and failover as for the pool host's own topics. No body logs in a seat and no
body keeps a pool of its own.

A body still runs Claude Code in its own machine, because its workspace, tools
and MCP servers live there. Its transcripts stay in a private Claude
configuration directory of the body. That directory holds no
`.credentials.json` and is never shared with another being.

### Seat proxy

Seat credentials never leave the pool host. A seat proxy on the pool host
serves each body over its own channel:

- a vsock port for a virtual machine on the pool host, with its context ID
  checked, as `pool-call.py` already does;
- a body-bound authenticated channel for a body on another host.

The body's Claude Code reaches the proxy through `ANTHROPIC_UNIX_SOCKET` or
a local forwarder, and carries a placeholder bearer that is not a secret. For
each request the proxy:

1. asks the broker for the body's seat (pinned per body and native session,
   with a per-seat concurrency cap);
2. replaces the bearer with that seat's credential and forwards the request;
3. records the rate-limit headers for the seat centrally;
4. enforces the body's daily cap, and can cut one body off at once;
5. applies the [pool breaker](claude-credential-pool.md#pool-breaker): spend
   without a human message raises alerts, an automatic session keeps its seat
   but is never moved to another one, and sustained request velocity holds
   it. The body's console worker declares Gateway's human marker for each
   typed turn over the same channel.

Failover moves the pin at a turn boundary. The transcript is already local, so
nothing is copied.

The proxy, its isolation guarantees and the measured cache behaviour are in
[claude-credential-pool.md](claude-credential-pool.md#seat-proxy-for-bodies-outside-the-pool-host).
Seat assignment is sticky per native session: a new session or an exhausted
seat is the only reason to change it, never a turn. Sharing seats never
crosses sessions, conversations or memory between daimons. The isolation
proof (two bodies on one seat) is repeated for every new proxy release.

These were proven on disposable virtual machines before any living body
depended on the proxy:

- Claude Code accepts the proxy endpoint with a placeholder bearer and behaves
  as a subscriber (subscription type and rate-limit tier supplied by the lease);
- rate-limit readings reach the proxy and the console's status line;
- the prompt-cache cost of a custom endpoint is measured;
- the Gateway worker and the console accept the `seatProxy` profile
  selection (fixture tests; a live Gateway turn in a guest is the remaining
  proof);
- one native session continues when the proxy switches seats.

If the endpoint is refused, the fallback is a leased long-lived seat token.
It comes from `claude setup-token`: inference-only scope, valid for one year,
minted once per seat on the pool host. An in-pane launcher passes it to
Claude Code on a pipe through `CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR`,
never in the environment, argv or a file. Minting a new token does not revoke
the old one, so confirm how to revoke a token before minting any.

### Human step

- Proxy over the pool host's existing slot logins: nothing new, only the
  existing periodic re-login of each seat on the pool host.
- Token fallback: once per seat per year, on the pool host. A person completes
  the browser sign-in, because claude.ai shows a human challenge to automated
  browsers that must not be bypassed, and returns the code through a secure
  drop. Nothing is done per body.

## Preconditions (all must hold before the cutover)

1. Free disk on the body above the floor (15 % or 100 GB, whichever is smaller).
2. The body reaches the shared pool through the seat proxy, and the pool has
   usable seats with valid logins. Check this on the pool host, as a separate
   step: `fleet_body_check.py --only pool,pool_logins --verify-logins`.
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
     - the shared pool's lease, `cliVersion` and `sdk` as above.
     - `sharedSkillsDirectory` is the body's shared skills root.
     - `bodyGuidanceFile` is written for this being. Never reuse another
       being's.
     - `consoleDefault` names a template that uses the shared pool.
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

1. **Stop ingress first.** Stop the old Telegram listener, so no new human
   message can start a turn.
2. **Wait until nothing runs.** No busy session and no running native turn.
   Then take a `backup()` of the journal and copies of its `.files`,
   `.visual` and `.voice` directories.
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
     card before `plan`. The Observer runs on Claude Sonnet through the shared
     pool (`observer_model`), so a body whose Codex quota is exhausted can
     still refresh its cards.
   - **Never replay** a failed or uncertain input.
   - **Goals.** Paused and blocked goals stay with their status on the
     archived thread.
6. **Select Claude for new topics.** Add `new_topic_harness = "claude"` to
   `[interaction]` in the same TOML, so it is adopted with the same restart.
   It needs the owner profile's `consoleDefault` template (with the shared
   pool) and `interaction.topic_workspace_root`; topics opened afterwards get
   their own folder and a console from that template, with its `codeMode`.
   Topics opened between the body's migration and this restart are still
   Codex topics: move them with step 5.
7. **Move the general conversation** with `general_harness = "claude"`
   ([general-conversation-harness.md](general-conversation-harness.md)).
   - Follow the preconditions of
     [general-conversation-cutover.md](general-conversation-cutover.md):
     `integrator_claude_qualification.py`, an `entry-readiness` showing a
     quiescent general, the boot packet and a disposable rehearsal.
   - Move it **in place**, preserving its history: the same topic and session,
     with the retained Codex thread as the binding anchor and its history
     carried as the continuity seed. The fleet does not use the fresh-topic
     variant of the cutover document.
   - Settle uncertain deliveries by evidence only.
8. **Deploy the Conversation app from the same release.**
   - Copy the release's `dashboard/` and `scripts/` into a new directory
     and select it with the app unit's drop-in (`WorkingDirectory` and
     `PYTHONPATH`). Keep the previous directory, drop-in and unit file for
     rollback.
   - Before the restart, check that the app's Python environment satisfies
     the release's `dashboard/requirements.lock`, and that `create_app()`
     builds with the body's configuration as the service user.
   - Restart only the app unit, while no Gateway turn runs.
   - Read back: the unit is active, the running process uses the new
     directory, its provider sends `input submit-human`, and `/health`
     answers. Do not send a test message; the human's next message is the
     live test.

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
    observed. It settles the delivery, not a heartbeat execution the same
    restart left unresolved ([interaction.md](interaction.md)).

Never send `stop` or a bare `all` (a global Stop), and never use
`input submit` to manufacture a test.

## Bodies migrated before the new-topic harness

A body that was moved before its Gateway release supported
`interaction.new_topic_harness` still opens new topics on Codex. After the
release that adds the key is deployed on it:

1. Confirm the owner profile names `consoleDefault` with a template that
   uses the shared pool, and that `interaction.topic_workspace_root` is set.
2. Add `new_topic_harness = "claude"` under `[interaction]` in the body's
   Gateway TOML (keep a copy of the previous file), and check it with
   `daimon-gateway --preflight`.
3. Restart the Gateway once, while no turn runs, as for any TOML change.
4. Run `fleet_body_check.py`: `new_topic_harness` must pass.
5. List the Codex-default topics opened since the body's migration with
   `topic_harness_migration.py inventory` and move each with that tool.
   Topics the human opens after the restart need nothing.

Rollback is the previous TOML and one restart. Topics opened while the key
was set keep Claude.

## Same behaviour as the reference body

Every behaviour qualified on the reference body applies to every daimon by
default. A per-daimon difference is an explicit option, named in the check
with `--option KEY`. Save the reference body's report and run each body
against it with `--reference`. The `reference_drift` check lists every
comparable value that differs: release, worker flags, general harness,
new-topic harness,
provider fallback, Observer model, language, identity selection, Claude Code
version, model, effort and access mode.

## Verification

```sh
python3 -B "$release/scripts/fleet_body_check.py" --config "$gateway_toml" \
  --gateway-bin "$release/daimon-gateway" --expect-tag "$tag" --expect-claude "$version" \
  --unit "$gateway_unit" --teledaimon-unit "$teledaimon_unit" [--system] \
  --service-user "$user" [--keep TOPIC ...] \
  [--reference reference-report.json --option KEY ...]
```

The script writes nothing itself and opens the journal read-only. It lists
uncertain inputs as information, and it exits 0 when every check passes.

- `--verify-logins` belongs only to the separate pool-host step. There the
  broker's report may create its own state file, and `claude auth status`
  may refresh a slot's login. Run it as the pool's owner.
- `--only` checks named checks on their own. An unknown name is a usage
  error, and a requested check that could not run fails.
- The same script gives the baseline before the pass.

Then confirm on the real path:

- `--observe-status` of a topic names Code Mode and a pool slot;
- the Conversation app runs the release's `dashboard/`. The check script
  does not cover the app yet, so read it back as in cutover step 8;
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

To roll back the Conversation app alone, restore its previous drop-in,
reload systemd and restart only the app unit.

Before verification, `topic_harness_migration.py revert` withdraws a topic's
seed and console selection. Once a Claude turn has consumed the seed, recover
forward. The pool and lingering are additive and can stay.
