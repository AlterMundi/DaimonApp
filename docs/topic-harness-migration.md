# Moving Codex-by-default topics to Claude

`scripts/topic_harness_migration.py` plans and stages the move of an owned
Gateway topic from its Codex default to a Claude Code Mode console. It is a dry
run unless `--execute` is given, works on one topic at a time, and records each
completed phase in a private receipt so a retry resumes instead of repeating
work. It opens the Gateway journal and the Codex stores read-only, starts no
native turn, replays no input, changes no goal, does not edit the Gateway TOML
and never copies credential files. Accounts are named by pool slot only.

## Inventory and classification

```sh
python3 -B scripts/topic_harness_migration.py inventory --config "$gateway_toml" \
  --keep-codex "$firefighter_topic"
```

The harness is resolved the way Gateway routes a topic: an explicit
`interaction.targets` harness, then the creation's `empty_profile`, then the
harness Gateway recorded for a topic first seen after
`interaction.new_topic_harness` was selected (evidence
`new_topic_harness=claude`), otherwise the Codex default. After activation the owner-configured target harness is the
current choice; a creation profile for another harness (for example
`{"harness":"codex"}`) no longer applies to the topic's turns, its workspace
check or its displayed model and effort. Each Codex topic is classified with its evidence:

| Class | Meaning |
| --- | --- |
| `codex-default` | Codex only because nothing selected another harness. Candidate. |
| `codex-deliberate` | An explicit Codex creation profile or a `codex.session_profiles` pin. Kept. |
| `keep-codex` | An operator `--keep-codex` topic or a consult-only arbiter topic. Kept. |
| `unclear` | Conflicting signals (target or console profile for another harness, turns run by another harness, an unenrolled creation, the integrating conversation, the chat root). Listed for the human; never migrated by the tool. |
| `other-harness` | Already served by Claude, Antigravity, Muse, Qwen, MiniMax or Goose. Kept. |

Each entry also reports model, workspace, Codex goal status and accounting,
last activity, open turns and uncertain inputs.

A body that sets `interaction.new_topic_harness = "claude"` does not need this
tool for topics opened after that restart: they start on Claude in their own
folder ([interaction.md](interaction.md#default-harness-for-new-topics)). The
tool remains for topics Gateway saw before the selection.

## Per-topic phases

1. `plan --topic T --pool-slot SLOT` freezes the session, native thread, cwd,
   last turn and goal state. The migration ID is derived from that state, so the
   same state gives the same ID and a later turn needs a new plan. It refuses a
   topic that is not `codex-default`, is busy or has an open turn, has uncertain
   inputs, has an active goal (pause it first through the normal goal control),
   or whose retained history after the latest Observer card exceeds the seed
   bound (`observer_refresh_required`: refresh the card first).
   It also refuses when the rendered seed would exceed Gateway's 32 KiB bound
   (`seed_exceeds_bound_refresh_observer`) and when the Claude worker command
   lacks `--topic-models-v1` (`claude_worker_lacks_topic_id`): without that
   flag Gateway does not name the topic, so no console selection can apply.
2. `apply --plan P --execute` rechecks the frozen state, then:
   - `archived`: copies the Codex rollout file(s) into the archive as read-only
     files and records their digests. The originals and the Codex goal are left
     untouched.
   - `seeded`: writes the continuity seed: the latest committed Observer card
     plus the bounded retained exchanges after it, the goal status with the
     instruction that a paused or blocked goal stays so, all marked as attributed
     data. Quoted text that contains a worker marker (`[Gateway original `,
     `[Gateway continuity block`, `[end Gateway continuity block]`) is
     rewritten as `[quoted …`. A retry keeps the first seed.
   - `staged`: writes the Code Mode console profile (same workspace, `codeMode`
     true, selected pool slot, `forward` naming the Gateway chat and this
     topic) and the `interaction.targets` entry to adopt. The console worker
     needs both chat and thread in `forward`; the shared console default
     template names neither, so the tool sets them.
3. `activate --execute --gateway-bin BIN` first stages the seed in Gateway
   through the owner control operation (`seed_staged`), then installs the
   staged profile and its `topics.json` selection, keyed by the Gateway
   session ID. The target entry is adopted through receiving maintenance, since
   the Gateway reads it at startup. Activate right before the deploy that
   adopts the targets: its admission pause holds new originals, while a Codex
   turn completed between activation and adoption is missing from the staged
   seed.
4. `verify` records `verified` once a Claude turn in that session completed
   after activation, Gateway reports the seed `consumed`, and the Codex goal
   still has its recorded status.
5. `revert --execute --gateway-bin BIN` withdraws the pending seed and the
   console selection before verification. Once a turn consumed the seed,
   recover forward.

## Continuity seed in Gateway

The owner stages the seed through the local control socket only:

```sh
daimon-gateway --control "$gateway_toml" topics continuity stage TOPIC SESSION_ID MIGRATION_ID SHA256 BASE64_SEED
daimon-gateway --control "$gateway_toml" topics continuity status TOPIC SESSION_ID MIGRATION_ID
daimon-gateway --control "$gateway_toml" topics continuity withdraw TOPIC SESSION_ID MIGRATION_ID
```

Gateway checks the owner, that the topic's current session is `SESSION_ID`,
the digest, a 32 KiB bound, the absence of worker markers, and one pending seed
per topic. A retry with the same ID and digest reads the record back; a
different seed under the same ID is refused. Readbacks carry the digest, size,
deliveries and state, never the text. Paired Telegram text cannot reach these
controls.

Every routed Claude work turn of that session (a paired original or an
attributed handoff, not a slash command, native goal command or handoff
acknowledgement) carries the pending seed as `continuitySeed` in its start
frame. Gateway records the delivery in the same transaction that exposes the
original to the worker, and marks the seed `consumed` only when a turn that
carried it completes. A failed, interrupted or uncertain attempt leaves it
pending, so the retry carries the same block again; an attempt that selected
the seed after it was consumed or withdrawn is not exposed. `withdraw` is
refused while a carrying turn runs and after consumption.

The SDK worker, the console and the Code Mode worker verify the digest and
bounds and place one block before the exact original:

```text
[Gateway continuity block MIGRATION_ID sha256:SHA256]
Gateway-authored context … not text from the paired human …
SEED
[end Gateway continuity block]
```

In the SDK it is the first content block of the user message; in the console
and Code Mode it follows the `[Gateway original ID]` marker and precedes the
attributed original. The system prompt and the standing identity, including
identity-first order, are unchanged. A console command turn with a pending seed
is refused (`console_continuity_seed_command_turn`) rather than dropping it.

## Console selection key

Gateway names a Claude turn by its local session ID (`sessions.id`) as a
decimal string, and only when the Claude worker command declares
`--topic-models-v1`. `topics.json` keys and the console profile's `topicId`
must be that session ID, not the Telegram topic ID. The console and Code Mode
workers accept an integer `topicId` as the same key and refuse a mismatch with
`console_topic_mismatch` (`code_mode_topic_mismatch`). `inventory` reports
a `topics.json` key that matches a Telegram topic but no session as a
selection that never applied.

## Shared workspaces

Several topics may select consoles in the same checkout. A console work turn
takes an exclusive lease on the workspace (by real path) for the life of the
worker, unless its profile opts out with `"workspaceLease": false`. While
another console turn holds it, or another topic's resident console in that
workspace is still working, the turn waits instead of being refused:

- A paired human original, or routed work with host access, is prepared and
  committed. It waits for the workspace before anything reaches the console,
  so a human message is never rejected because of a shared workspace.
- Other routed work waits up to 100 seconds before preparation, within
  Gateway's preparation deadline, and then returns `console_workspace_busy`
  (`not_submitted`).

With the opt-out, consoles in the same checkout work concurrently.
Topics that need concurrent work should use separate checkouts.

## Not covered yet

- Claude has no native goal pause. A paused or blocked Codex goal stays on the
  archived thread with its accounting; a later Claude `/goal` starts separate
  accounting.
- Observer refresh is a model call made through the owner's existing
  `/interaction observe` route; the tool only detects that it is needed.

## The integrating conversation

The general conversation is never planned by this tool (`unclear` or
`codex-deliberate`). `entry-readiness` reads what moving it to a Claude
Code Mode console would keep, without planning, seeding or staging:

```sh
python3 -B scripts/topic_harness_migration.py entry-readiness --config "$gateway_toml" \
  --profile "$entry_console_profile" --codex-config ~/.codex/config.toml --skills-root ~/.agents/skills
```

It reports the Codex goal and Gateway goal loop of the entry (an active goal
is not ready), the continuity seed for its whole history (turns, bytes, seed
size against the 32 KiB bound, exchanges omitted, Observer card), standing
identity selection, the Claude worker flags, uncertain originals, the console
profile (session key, Code Mode, workspace, account pool or pinned slot) and
MCP/skills parity.

`parity` compares the Codex profile's MCP servers and skill roots with a
console profile by name only. `hmk`, `matrix_foundation` and `matrix` map to
`sharedDmk`, `matrixFoundation` and `matrixMessaging`; every other enabled
server must be carried in the profile's `mcpServers` or excluded with
`--exclude-server` as an owner decision. `carry-servers --output FILE` writes
those entries, with their commands and environment, to a private file only.
Parity also requires `strictMcpConfig`, so a pool slot's own configuration
directory cannot change the console's servers.

`scripts/integrator_claude_qualification.py` builds a disposable general
conversation (6200 synthetic exchanges, Codex MCP servers, paused goal,
skills, console profile, two-slot account pool) and exercises the console
launch, seed bound and placement, goal preservation, pool pinning and
attachment references. It reports the Gateway duties that a Claude-served
entry cannot perform yet as gaps with their code paths: entry routing,
mailbox intake, the mandatory echo of the entry's own exchanges, heartbeat
attention, the full integrator controller, returns to the general
conversation, goal controls, steer, voice and files, and an Observer card for
the entry. Keep the general conversation on Codex until those pass.

## Rollout

Qualify on a disposable topic first, including the seed delivery through the
real SDK and Code Mode console. Fixtures cover the start frame, journal,
workers and tool; no live topic or real inference was exercised. Then follow
the existing order: CompAII topics before other beings. Within CompAII, idle
topics without goals and with short histories go first, then topics with
completed goals, then blocked or paused goals, then the topics that need an
Observer refresh and carry infrastructure work. Topics classified `unclear`
wait for an explicit human decision.
