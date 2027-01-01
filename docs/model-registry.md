# Model registry: one source of truth for the latest models

Nicolás asked that everything we run sticks to the latest model whenever it can, and that a harness update changes a single source of truth that every model consumer follows. This document describes how that works.

## Families, not model names

A **model family** is written `provider:family`: `openai:sol`, `openai:astra`, `openai:terra`, `openai:luna`, `anthropic:opus`, `anthropic:sonnet`, `anthropic:haiku`, `anthropic:fable`, `google:gemini`, `qwen:max` and `meta:muse`. The registry maps each family to its newest concrete model and to an anchored lineage pattern (`match`):

- [`deploy/models/registry.toml`](../deploy/models/registry.toml) ships with every release. It is compiled into the Gateway as the fallback.
- The host registry at `~/.config/daimon-models/registry.toml` (or `$DAIMON_MODEL_REGISTRY`) overrides it family by family. The daily routine keeps it current, and the Gateway re-reads it whenever the file changes.

Consumers reference a family and set their own effort: the Codex default (`[codex] default_model`), the observer (`observer_model`), session-table rows, and native model profiles such as `~/.codex/sabio-astra.config.toml` (`model` and `[agents] default_subagent_model`). The arbiter topics use their profile. The Gateway resolves the concrete model at turn start (`src/model_registry.rs`):

| Value | Resolves to |
|---|---|
| `openai:sol` | the registry entry; an unknown family fails the turn before any input is submitted |
| `gpt-6.1-sol` (an older member of a lineage) | the family's newer model; a newer concrete value is never downgraded |
| `pin:gpt-6.1-sol` | exactly `gpt-6.1-sol` (a deliberate pin) |
| anything else (`opus`, `fixture-model`) | itself, unchanged |

Because old lineage names resolve forward too, rows and fleet bodies that still hold concrete names follow the family without being migrated.

## Daily SysOps routine

`daimon-model-registry.timer` runs at 01:10 UTC, after the preventive SysOps pass and its harness-currency read. It calls `scripts/model_registry.py update --config ~/.config/daimon-models/routine.toml` from the serving release (see [`routine.example.toml`](../deploy/models/routine.example.toml)). On each run it:

1. Reads every installed harness's model catalog: `codex debug models` (listed models, plus upgrade hints), `adapters/claude-contract/models.mjs` (Claude's aliases and the concrete models they resolve to; metadata only), and Qwen's configured providers. Antigravity, Muse and MiniMax have no catalog reader yet. Their families stay where they are and appear under `unobserved`.
   The release that removes the old Claude worker needs one step before it is installed, while the release before serves: in `routine.toml`, `[observe.claude] command` changes from `adapters/claude/gateway-worker.mjs --observe-models` to the one of [`routine.example.toml`](../deploy/models/routine.example.toml). The release before has `models.mjs` too, so the same file serves it after a way back. The release before that one does not: a way back that far asks for the old command again.
2. Moves each observed family to the newest model in its lineage that the harness lists. A move is held, with an alert, if the newer model drops a reasoning effort the current one supports. Claude's catalog lists what its aliases resolve to, not every model an account may use, so an alias that points to an older model never moves a family back; a Codex model that leaves the listed catalog still does, with an alert.
3. Writes the host registry atomically, keeping a backup under `~/.local/state/daimon-models/backups/`.
4. Rewrites **native pins**, the files a harness reads by itself, such as `~/.codex/config.toml` and Claude `topicModels` in the carry profile. Each file is backed up first. `form = "alias"` writes a Claude alias such as `opus`, which the Claude CLI already keeps on the latest model.
5. Propagates through the fleet route. For each `[[fleet.bodies]]` entry in `daimon-deploy.toml`, it sends the registry to `/home/agent/.config/daimon-models/registry.toml` and rewrites the body's `[[fleet.pins]]`, keeping `.before-model-STAMP` copies. Values written as `pin:` are left alone.
6. Raises a daimon-alerts incident through the host's existing producer binding, phase `model_registry`, in any of these cases:
   - a family cannot resolve (`dispatch_unresolved`);
   - a harness points to a model it cannot list, meaning the client is too old;
   - a harness is behind its latest release according to harness currency;
   - a catalog is unreadable;
   - a family fell back to an older model;
   - an identity-first family moved to a model without a reviewed Codex appendix;
   - a pin or a body failed.

   Incidents resolve on the first pass that no longer observes the problem.

The run receipt is saved in `~/.local/state/daimon-models/state.json`. Use `--dry-run` to preview a pass, and `--no-fleet` or `--no-alerts` to narrow one.

## One-time migration to families

Once the serving release resolves families (it ships `deploy/models/registry.toml`), `model_registry.py migrate --config … --apply` rewrites existing pins to their family, for example `gpt-6.2-astra` → `openai:astra` and `gpt-6.2-sol` → `openai:sol`. It covers the gateway template, the native Codex profiles and idle journal rows; busy rows are retried on a later run. It refuses to run on an older release. Before rolling back to a release that cannot resolve families, run `migrate --revert --apply`, which writes the current concrete models back.

`scripts/model_migration.py` takes its old→new mapping from the registry. It no longer carries a fixed table.

## Tests

`cargo test model_registry` covers resolution. `python3 -B scripts/model_registry_test.py` covers the routine: catalog parsing, moves, effort holds, alerts, pins, fleet propagation, dry runs and the migration.
