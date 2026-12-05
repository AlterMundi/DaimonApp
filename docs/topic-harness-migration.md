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

The harness is resolved the way Gateway routes a topic: the creation's
`empty_profile`, then a configured `interaction.targets` harness, otherwise the
Codex default. Each Codex topic is classified with its evidence:

| Class | Meaning |
| --- | --- |
| `codex-default` | Codex only because nothing selected another harness. Candidate. |
| `codex-deliberate` | An explicit Codex creation profile or a `codex.session_profiles` pin. Kept. |
| `keep-codex` | An operator `--keep-codex` topic or a consult-only arbiter topic. Kept. |
| `unclear` | Conflicting signals (target or console profile for another harness, turns run by another harness, an unenrolled creation, the integrating conversation, the chat root). Listed for the human; never migrated by the tool. |
| `other-harness` | Already served by Claude, Antigravity, Muse, Qwen, MiniMax or Goose. Kept. |

Each entry also reports model, workspace, Codex goal status and accounting,
last activity, open turns and uncertain inputs.

## Per-topic phases

1. `plan --topic T --pool-slot SLOT` freezes the session, native thread, cwd,
   last turn and goal state. The migration ID is derived from that state, so the
   same state gives the same ID and a later turn needs a new plan. It refuses a
   topic that is not `codex-default`, is busy or has an open turn, has uncertain
   inputs, has an active goal (pause it first through the normal goal control),
   or whose retained history after the latest Observer card exceeds the seed
   bound (`observer_refresh_required`: refresh the card first).
2. `apply --plan P --execute` rechecks the frozen state, then:
   - `archived`: copies the Codex rollout file(s) into the archive as read-only
     files and records their digests. The originals and the Codex goal are left
     untouched.
   - `seeded`: writes the continuity seed: the latest committed Observer card
     plus the bounded retained exchanges after it, the goal status with the
     instruction that a paused or blocked goal stays so, all marked as attributed
     data. A retry keeps the first seed.
   - `staged`: writes the Code Mode console profile (same workspace, `codeMode`
     true, selected pool slot) and the `interaction.targets` entry to adopt.
3. `activate --execute` installs the staged profile and its `topics.json`
   selection, keyed by the Gateway session ID. The target entry is adopted
   through receiving maintenance, since the Gateway reads it at startup.
4. `verify` records `verified` once a Claude turn in that session completed
   after activation and the Codex goal still has its recorded status.
5. `revert --execute` withdraws the console selection before verification.
   After a Claude turn was admitted, recover forward.

## Not covered yet

- Delivery of the staged seed as the Gateway-authored continuity block of the
  first Claude turn (see "Continuity when the selected harness changes" in
  [interaction.md](interaction.md)). The console profile has a closed schema,
  so the seed cannot ride in it. Until Gateway consumes it, the seed is staged
  only, and activation should wait.
- Claude has no native goal pause. A paused or blocked Codex goal stays on the
  archived thread with its accounting; a later Claude `/goal` starts separate
  accounting.
- Observer refresh is a model call made through the owner's existing
  `/interaction observe` route; the tool only detects that it is needed.

## Rollout

Qualify on a disposable topic first, including the seed delivery and the Code
Mode console, then follow the existing order: CompAII topics before other
beings. Within CompAII, idle topics without goals and with short histories go
first, then topics with completed goals, then blocked or paused goals, then the
topics that need an Observer refresh and carry infrastructure work. Topics
classified `unclear` wait for an explicit human decision.
