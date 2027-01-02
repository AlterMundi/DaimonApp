# DaimonApp

DaimonApp is a conversation and work surface for a human and their daimon.
A Topic is a durable place for ongoing work. It keeps its own identity and
history as people move between Conversation, voice, and optionally Telegram.

- **DaimonApp** provides the user-facing Conversation, voice, attachments, and
  session controls (`dashboard/`, `clients/`).
- **The new core** answers: one entry for each conversation (`daimon-entry`), which
  owns its queue, its goal, its session and its deliveries, over a harness adapter
  (`crates/`, `adapters/`).
- **DaimonGateway** receives what people write, gives each message to the entry of its
  conversation through the ingress journal, produces the heartbeat and serves the app
  (`src/`).
- **TeleDaimon** is the Telegram transport of a paired Gateway (the same program).

Claude Code, Codex, Antigravity, Muse and the harnesses that speak ACP (Qwen, MiniMax,
Goose) have an adapter. What each one offers depends on the harness: see the
[adapter conformance runbook](docs/runbooks/core-adapter-conformance.md).

Start with the [documentation index](docs/README.md). How a Topic is served is in
[the production entry](docs/core-rewrite-entry.md), what the Gateway does for it in
[the operator guide](docs/interaction.md), and how a being is installed and updated in
[releases and deployment](docs/daimon-deploy.md).

DaimonApp is distributed under the [MIT License](LICENSE). The project grew from
[Telecodex](https://github.com/Headcrab/telecodex), a Telegram bridge for Codex; the
Gateway's program keeps that name.

## Layout

```text
crates/      the core, its entry, the engine flag, the API client
adapters/    one adapter for each harness, and what they share (kit)
src/         the Gateway and TeleDaimon
dashboard/   the app's server and its web client
modules/     what a conversation can have beside its harness
scripts/     operation: Topics, releases, checks
deploy/      daimon-deploy
tests/       journeys and suites; core_journeys and core_routes are the core's
```

## Development

The toolchain is [Rust 1.95.0](rust-toolchain.toml).

```bash
cargo build                                           # the Gateway
cargo build -p daimon-entry -p daimon-adapter-claude  # the core with one adapter
cargo test -p daimon-core
python3 -B tests/core_journeys/run_all.py target/debug/daimon-test-entry target/debug/daimon-reference-adapter
```

[CONTRIBUTING.md](CONTRIBUTING.md) says how a change is made and checked. The journeys
use synthetic Telegram, harnesses and identities: none calls a model.

## Shared Apps menu and own-home Sessions

A receiving dashboard can set `launcher_url = "https://your-pair.example.org/apps/"`
and run the existing `dashboard.operator publish-menu` operation to select **Apps**
in that human's own bot. No Main/named BotFather registration is needed for this
HTTPS menu entry. Omitting the setting preserves the existing Sessions menu.
The launcher URL must not be another bot's Telegram deep link.

When Sessions also has a private proxy mount on that pair's home, declare its exact
HTTPS origin in `additional_origins`. Keep the current prefix and preserve Origin,
Cookie, Authorization and Set-Cookie through that private route. Never copy the
public launcher's credential stripping or rewrite Origin to simulate authorization.
Additional origins grant no bot/user, resource, companion or control permission.

For an existing alert-decorated Apps menu migration, select the configuration and
menu while only the web sidecar is stopped, then start it. Attention adopts the new
target only after observing that exact configured menu under its existing binding.
Keep previous menu/config receipts; do not restore delivery journals or native state.

Interaction product planning: [full roadmap and continuous-voice delivery plan](docs/interaction-roadmap.md), with linked milestones and qualification.
