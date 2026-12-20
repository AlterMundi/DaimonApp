# Antigravity through its SDK runtime (`daimon-agy-sdk-adapter`, #1789)

An adapter of the core contract (1.10) that drives `localharness`, the runtime
of the Antigravity SDK (PyPI `google-antigravity`), instead of `agy acp`. It
serves every agy topic of every daimon. Nothing in it names a topic.

```
daimon core ── JSON lines ── daimon-agy-sdk-adapter (kit)
                                  │ spawns itself as
                                  ▼
                     daimon-agy-sdk-adapter --relay LOCALHARNESS
                       ├─ bridge  127.0.0.1:P  ── HTTPS ──▶ daily-cloudcode-pa.googleapis.com
                       │                                   oauth2.googleapis.com (refresh)
                       └─ localharness (clean env) ◀─ WebSocket ─▶ JSON lines to the adapter
```

The relay starts localharness, does its handshake (a length-prefixed
`InputConfig`, an `OutputConfig` with port and key) and relays its WebSocket as
JSON lines. localharness believes it talks to the Gemini API at
`http://127.0.0.1:P` with the key `dummy`. The bridge wraps each request the way
agy 1.6.1 does for Code Assist (`project`, `model`, `userAgent`, `requestId`,
`request`), sends it to `daily-cloudcode-pa.googleapis.com` with the account's
OAuth token, and unwraps `response` from every SSE event on the way back.

## agy's User-Agent

Every call to Code Assist carries agy's own `User-Agent` header. Code Assist
offers the Gemini 4 models (Carbon, Neon, Hydrogen, Helium) only to it: with a
bare `antigravity`, `fetchAvailableModels` does not list them and a call to
`gemini-4-neon-high` answers `404 NOT_FOUND`. agy 1.6.1 sends

```
antigravity/cli/1.6.1 (aidev_client; os_type=linux; arch=amd64; cl=1048171266; auth_method=consumer)
```

The relay reads it from the installed agy when it starts, so an update of agy
needs no change here: the version from `agy --version`, the changelist from
the build stamp in agy's binary (`changelist N with baseline N`), the system
and architecture from its Go build settings (`GOOS`, `GOARCH`).
`auth_method=consumer` is agy's value for a signed-in Google account, the only
login the bridge uses. agy is `--option agy=PATH`, or else `agy` on the
adapter's `PATH`, or else `$HOME/.local/bin/agy`. `--option user-agent=...`
gives the whole header instead. If neither works, the bridge sends
`antigravity`, says why on stderr, and Gemini 4 models are refused. The header
chosen (or the reason) is in `agy-sdk-health.json` under `user_agent`.
`--check-bridge` asks with the same header and lists the models it gets.

Code Assist names Gemini 4 models with their level (`gemini-4-neon-high`, not
`gemini-4-neon`). The plain name answers 404 with any header.

## Paid routes are never used

- localharness and every command it runs start with `GEMINI_*`, `GOOGLE_*`
  (including `GOOGLE_API_KEY`, `GOOGLE_APPLICATION_CREDENTIALS`,
  `GOOGLE_CLOUD_PROJECT`, `GOOGLE_GENAI_USE_VERTEXAI`, `GOOGLE_GEMINI_BASE_URL`),
  `VERTEX*`, `CLOUDSDK_*` and `ANTIGRAVITY_HARNESS_PATH` removed.
- The bridge talks only to `https://daily-cloudcode-pa.googleapis.com` and
  `https://oauth2.googleapis.com/token`, the same as agy, or to a loopback URL
  in tests. It refuses any other URL.
- The project is the one `loadCodeAssist` gives the account (on a consumer
  account `aicode-consumers`, the free plan). No Vertex endpoint, no API key,
  no ADC and no service account are configured. MCP servers never get
  `authProviderType`.

## The account and its token

The account is agy's own login in `$HOME/.gemini/antigravity-cli/antigravity-oauth-token`.
`HOME` is the adapter's `--env HOME=...`. Sign in once with agy on that `HOME`.

**Refresh is transparent.** On every request the bridge reads the file again.
If the token there is good for more than 5 minutes, it is used. Otherwise the
bridge refreshes with the file's refresh token at Google's token endpoint and
keeps the new access token **in memory only**. agy's file is never written. A
thread checks every minute, so a token is renewed before it expires, not at
the first failed call. A 401 refreshes once and retries the same request. When
agy writes a newer token into the file, the bridge uses it. No person has to act
and no turn fails while the refresh token is valid. An `invalid_grant` answer
means the login was revoked. The health file then says to sign in again with agy.

Refreshing needs agy's OAuth client (an "installed app" client: its id and
secret are in agy's binary and are not secret by design). Give it as a private
file (mode 0600, owned by the adapter's user):

```json
{ "client_id": "1071006060591-….apps.googleusercontent.com", "client_secret": "GOCSPX-…" }
```

with `--option oauth-client=/path/to/agy-oauth-client.json`. Without it the
bridge serves only while the token in the file is fresh, which agy keeps fresh
only while agy runs.

## Configuration

```
daimon-agy-sdk-adapter --harness antigravity --profile sdk --state-dir STATE \
  --native /usr/local/bin/daimon-agy-sdk-adapter \
  --native-arg --relay --native-arg /opt/agy-sdk/0.1.24/google/antigravity/bin/localharness \
  --native-arg --sha256 --native-arg 110d5e035156c0b2e686fb829bee5c60370178bdc7ad73424f9cac29face7a89 \
  --version-arg --relay-version --version-arg /opt/agy-sdk/0.1.24/google/antigravity/bin/localharness \
  --env HOME=/path/to/the/agy/account/home --env PATH=/usr/local/bin:/usr/bin:/bin \
  --option oauth-client=/path/to/agy-oauth-client.json \
  --option model=gemini-3-flash \
  --mcp-servers … --plugin-dir …
```

- **Pinned runtime.** `google-antigravity` **0.1.24**, wheel
  `google_antigravity-0.1.24-py3-none-manylinux_2_17_x86_64.musllinux_1_1_x86_64.whl`
  (sha256 `678c5c56a4efa8d94b90df808a93b339cf3ead498b01898272d5833c8c9ad13f`),
  binary `google/antigravity/bin/localharness` sha256
  `110d5e035156c0b2e686fb829bee5c60370178bdc7ad73424f9cac29face7a89`. Unpack
  it once into its own directory. Nothing is downloaded at run time. With
  `--sha256` the relay refuses another binary. `--relay-version` reports
  `localharness 0.1.24 sha256:110d5e035156c0b2`.
- Options (`--option K=V`):
  - `model`: the model (default `gemini-3-flash`). A change takes effect when the
    session is idle.
  - `effort`: the thinking level.
  - `oauth-client`: the OAuth client file described above.
  - `project`: a Code Assist project instead of the one `loadCodeAssist` gives.
  - `agy`: the installed agy, read for its `User-Agent` (default: `agy` on
    `PATH`, then `$HOME/.local/bin/agy`).
  - `user-agent`: the whole `User-Agent` header, instead of the one read from agy.
  - `storage-dir`: where conversations live (default `STATE/agy-sdk`).
  - `agy-skills`: agy's built-in skills directory (default
    `$HOME/.gemini/antigravity-cli/builtin/skills`).
  - `start-timeout-ms`: default 60000.
  - `relocate-confirm-ms`: default 1500.
  - `upstream` and `token-url`: loopback URLs for tests only.
- MCP servers come from the entry's `--mcp-servers` (stdio and HTTP; allowlists
  become `enabledTools`). localharness reads no `mcp_config.json`.
- Shared skills come from the plugin directories' `skills`, plus links to the
  enabled built-in skills (table below), as `skillsPaths`.

## What it declares and how

| Capability | How |
|---|---|
| `resume` | `sessionContinuationMode` RESUME of the same cascade id in the same storage. A new session uses CREATE_ONLY with an id the adapter picks |
| `steer` | a mid-turn message is plain `userInput` with no framing. localharness takes it after the running step, in the same trajectory (acknowledged `incorporated`). After the run is idle it is `queued`. Its user step carries only its text, so a steer is answered by the step with its text: an unanswered steer with the same text is declined, and steers written before the one taken and still unanswered were passed over (`declined`). Step indices are each localharness process's own |
| `interrupt: native` | `haltRequest`. From then on until the run is idle every tool is refused: the PRE_TOOL hook is denied (also an answer the kit gives for a hook asked before), and a tool confirmation is `accepted: false` |
| `native_goal {set, clear}` | the blocking STOP hook. The core's continuation is `CONTINUE` with the objective as reason |
| `controller_tools`, receipts, image attachments | the kit, `media` parts |

**Standing identity and the first words.** The kit's standing identity (the
owner's words and the files rule, the same source as the other adapters) goes
to `systemInstructions.appended.customIdentity`, at base level. A section
"Primero unas palabras" adds the rule *"Antes de lanzar un proceso o herramienta
largos, escribí primero un mensaje corto…"*. The PRE_TOOL hook enforces it. Before the
first tool call of a turn with human input, a tool is denied with the kit's
"Not yet: a person wrote…" (as with Claude), up to twice. If the model then writes
and stops without calling the tool again, the STOP hook continues it once.

**Native tools.** On: find, run command (and daemons), file edit/view/write,
grep, list, web search, read URL, task list. Off: subagents, workflows,
schedules, questions to a person, image generation. These compete with the
core's orchestration or have no person to ask.

## Built-in skills

| Skill | Decision | Reason |
|---|---|---|
| `antigravity_guide` | enable | docs of Antigravity itself; competes with nothing |
| `document_deliverables` | enable | xlsx, docx, pptx and pdf work; competes with nothing |
| `permissioned-github` | enable | how to use GitHub under restrictions; competes with nothing |
| `agy-customizations` | enable | reference of agy's customization system; competes with nothing |
| `mcp-app-development` | enable | building MCP apps; competes with nothing |
| `memory` | disable | agy's own memory competes with DMK and the shared memory |
| `conversations` | disable | managing agy conversations competes with the core and DaimonGateway |
| `run-workflow` | disable | multi-agent workflows compete with our orchestration (its tool is off too) |
| `automation` | disable | scheduled background automations compete with the core's own scheduling |
| `native_swarm` | disable | swarms compete with our orchestration |
| `native_swarm_sizing` | disable | swarms compete with our orchestration |
| `native_swarm_coordination` | disable | swarms compete with our orchestration |
| `swarm_monitor` | disable | a swarm role; swarms compete with our orchestration |
| `swarm_narrator` | disable | a swarm role; swarms compete with our orchestration |
| `swarm_pane` | disable | a swarm role; swarms compete with our orchestration |
| `generative_ui` | doubt (disabled) | renders HTML widgets in agy's chat; our surfaces may not show them |
| `ui-plugin-navigation` | doubt (disabled) | opens panels of agy's UI, which localharness has not |
| `theme` | doubt (disabled) | themes of agy's UI, which localharness has not |
| `plugin` | doubt (disabled) | installs agy plugins into the account's HOME, outside the owner's selection |
| `migrate-agent-settings` | doubt (disabled) | rewrites agy settings from other agents; overlaps the owner's selection |
| `migrate-workflows` | doubt (disabled) | rewrites agy workflows into skills in the account's HOME |
| `swarm` (plugin) | disable | agy's swarm plugin competes with our orchestration; plugins are never loaded |

The doubtful ones stay off until a person decides (`BUILTIN_SKILLS` in `src/config.rs`).

## Health

- `daimon-agy-sdk-adapter --check-bridge HOME --oauth-client FILE [--model M]`
  prints whether the token is from the file or refreshed, the project, the
  model's remaining quota and its reset, and the models the account offers. It
  makes **no model call**.
- `STATE/agy-sdk-health.json` holds the latest token state (`origin`, `ok`,
  why not) and the latest upstream error (status, model, message, quota reset).
- A 429 ends the turn as a quota refusal with the reset from
  `fetchAvailableModels`. A 503 or 529 is `busy`, and a 401 or 403 that a
  refresh did not fix is `unavailable`. localharness retries a model call at
  most twice.

## Risks

- The Code Assist wrapping and the OAuth client are agy's, read from agy
  1.6.1. They are not a public API, and Google can change them.
- localharness is a pre-1.0 binary. Its protocol (protobuf JSON over a
  WebSocket) was read from the wheel's descriptors. A new version must be
  pinned on purpose and run through the conformance suite and a live smoke.
- One process per session. Each holds a localharness (Go) and a relay.

## Planner and executor per role

localharness has no planner/executor orchestration. Its `HarnessConfig` takes
`models` (the main agent's model) and `customSubagents[].model`. agy's
`settings.json` `orchestrator` (planner, executor) is a feature of the agy CLI
and does not reach localharness. So this adapter chooses one model
(`--option model=`). A planner/executor split could only be emulated: the main
model as planner, plus a custom subagent with the executor's model that the
main model decides to call. The subagent tool is off by the orchestration
policy, and the Carbon and Neon models are not offered to the account used for
testing. For both reasons this is not done here.

## Fallback

The ACP route (`daimon-acp-adapter`, `agy acp`) stays as it is. To go back, an
entry names that adapter again. Both use the same agy login, so nothing
migrates. Conversations do not move between the two: each keeps its own store.

## Tests

- `cargo test -p daimon-adapter-agy-sdk`: protocol framing, Code Assist
  wrap/unwrap, SSE relay, token refresh against a fake token endpoint (the file
  is never written), 401 retry, the stripped environment, configuration and
  the built-in skills.
- `python3 -B tests/core_routes/conformance.py TARGET agy-sdk`: the conformance
  suite against a fake localharness (`tests/native_fixtures/localharness`), with
  the real relay in between.
