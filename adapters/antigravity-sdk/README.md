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

The account is agy's own login in `AGY_HOME/.gemini/antigravity-cli/antigravity-oauth-token`.
`AGY_HOME` is `--option agy-home=PATH`, or else the adapter's `--env HOME=...`.
Sign in once with agy on that HOME. With `agy-home`, localharness and every
command it runs keep the adapter's own `HOME` and `USER` (git, gh, ssh, cargo
and the CLIs of `~/.config` work as for the user); only the token, agy's
built-in skills and the fallback `AGY_HOME/.local/bin/agy` come from the
account's HOME. localharness reads `HOME/.gemini/config/{rules,rules.json,plugins,netbox.json}`
when they exist (checked with strace on 0.1.24: nothing else of `HOME/.gemini`
is opened and nothing there is written).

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
  - `agy-home`: the HOME of agy's account (token, built-in skills), when it
    is not the harness's `HOME`.
  - `subagents`: `on` gives `invoke_subagent` and the specialists below.
    Off when omitted (or any other value).
  - `subagent`: `NAME:MODEL[:DESCRIPTION]`, repeatable: a specialist the main
    agent may call with `invoke_subagent` on that model (see below), when
    `subagents=on`.
  - `subagents-file`: a JSON file `[{"name", "model", "description"}]` of
    more specialists.
  - `image-model`: the model of `generate_image` (default
    `gemini-3.1-flash-image`; `off` makes no images).
  - `project`: a Code Assist project instead of the one `loadCodeAssist` gives.
  - `agy`: the installed agy, read for its `User-Agent` (default: `agy` on
    `PATH`, then `$HOME/.local/bin/agy`).
  - `user-agent`: the whole `User-Agent` header, instead of the one read from agy.
  - `storage-dir`: where conversations live (default `STATE/agy-sdk`).
  - `agy-skills`: agy's built-in skills directory (default
    `AGY_HOME/.gemini/antigravity-cli/builtin/skills`).
  - `schedule`: not followed. Native schedules stay off whatever it says
    (health `schedule.refused` tells why).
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
| `interrupt: native` | `haltRequest`. From the Stop until the core commits a fresh prompt (after the run is idle or cancelled, and across a restart of localharness), every tool of every trajectory is refused: the PRE_TOOL hook is denied (also an answer the kit gives for a hook asked before), and a tool confirmation is `accepted: false`. With nothing at work the same holds. It ends everything: the running turn, its commands in the background, daemons and subagents |
| `halt` | the state of each trajectory says whether a turn, a task or a subagent is at work, and `haltRequest` ends it. Commands alone are no turn: a Stop at rest leaves them and names them, and the run that their end opens is stopped |
| `background {wakes}` | see "What goes on after a turn" |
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

**Native tools.** Every capability of localharness is on unless it fights
with something of ours:

| Capability | State | Why |
|---|---|---|
| find, run command (and daemons), file edit/view/write, grep, list dir, web search, read URL, task list | on | |
| `invoke_subagent` (the built-in `self` clone with the MCP servers, `research`, the specialists below, and `define_subagent`/`manage_subagents`) | off unless `subagents=on` | the previous adapter had none; on by explicit choice only |
| `run_workflow` (needs Python 3 on `PATH`) | on | |
| `schedule` | off, also when an option asks for it | a native wake-up runs outside the core's turns: the core neither owns nor can cancel it, so a Stop could not reach it (and its tools would be refused anyway) |
| `generate_image` | on | through the bridge on the subscription (`imageGenerationModelIds` of the account); files land in the app data dir |
| `ask_question` (`userQuestions`) | off | the surfaces are headless (Telegram): nobody answers it |
| agy memory / knowledge | off | DMK is the daimon's memory (the `memory` skill is off; localharness has no other memory tool) |
| policy auto-judge, budgets, sandbox, workspace containment | not set | localharness's defaults: no limit beyond the hooks |

**What goes on after a turn.** When the model ends its turn with something in
the background, localharness says `STATE_WAITING_FOR_TASKS` or
`STATE_WAITING_FOR_SUBAGENTS` instead of `STATE_FULLY_IDLE`, and asks no STOP
hook. The core's turn ends there, with the list of what is left (the steps
still active and the subagents' trajectories), and a goal waits for it. A
message meanwhile is answered and cuts nothing. The end of each one is told
once (its step is done, or its trajectory idle) and localharness wakes the
model with it by itself, in a run of its own whose words go to the
conversation that left the work. A goal that must go on while something is left
is given by an `automatedTrigger`, since no hook is open. Seen with the pinned
0.1.24 and a stand-in model. Limits:

- A daemon (`run_command` with `IsDaemon`) is not waited for: the turn ends at
  rest and the core has it on no list. Its end wakes the model all the same;
  one that ends with localharness is told by nobody.
- localharness says nothing when the model cancels a task of its own: it is
  on the list until the main agent rests.
- What a Stop ends, or what ends with localharness's process, is told by the
  adapter ("stopped", "ended with its process"): localharness tells neither.
- A worker whose core died keeps only the running turn: what that turn leaves
  in the background ends with it, and the next worker tells it once as lost, to
  the person and to the session. It is not watched and not started again.
- A session whose process was killed while it waited for a command says ever
  after that it waits, at rest and to a halt too, however it is closed and
  resumed. With nothing left of this process, that is taken as rest, and to a
  halt as the end of the turn. There a command that the model cancelled is
  known by its process: once none is left below localharness, seen twice in 5 s,
  it leaves the list. A daemon that runs meanwhile puts that off.

The `PRE_TOOL` hook gates every tool of every trajectory: after a Stop, and
with nothing at work that a turn of the core started, all are denied, a
subagent's included, until the core commits a fresh prompt. A subagent's tool is never held for the first
words (it speaks to nobody), a subagent's `STOP` hook is allowed at once (its
result is its parent's), and a subagent waiting for a confirmation is answered
like the main agent. A specialist's model refusal (a 429 of a Claude quota,
say) is its parent's tool result and does not decide how the turn ends: the
refusals the bridge tells are attributed to the subagent trajectory that
failed with their status (once per trajectory, its retries included; another
model than the main agent's first, else the same model), and the main
agent's end is classified only by a refusal of its own model left over,
with the status its error names.

**Specialists.** With `subagents=on`, each
`--option subagent=NAME:MODEL[:DESCRIPTION]` is a `customSubagents` entry: the owner's identity plus a section "Especialista"
(it works for the main agent, its answer goes back to it), the model by name
(localharness runs it on the main agent's endpoint, the bridge), the main
agent's skills (`inheritConfig`), and full tools (not localharness's
read-only default): view, edit, write, run command, find, grep, list, web
search, read URL, task list and images. No questions, subagents, workflows
or schedules of its own: the main agent orchestrates. Code Assist must route
the model: on 2026-12-20 the `claude-opus-5-5-*` and `claude-sonnet-5-5-*`
models answered `429 RESOURCE_EXHAUSTED` ("Third-party quota reached",
reset given) through `:streamGenerateContent`, i.e. routable, while a made-up
`claude-*` name answers 404.

## Built-in skills

| Skill | Decision | Reason |
|---|---|---|
| `antigravity_guide` | enable | docs of Antigravity itself; competes with nothing |
| `document_deliverables` | enable | xlsx, docx, pptx and pdf work; competes with nothing |
| `permissioned-github` | enable | how to use GitHub under restrictions; competes with nothing |
| `agy-customizations` | enable | reference of agy's customization system; competes with nothing |
| `mcp-app-development` | enable | building MCP apps; competes with nothing |
| `run-workflow` | enable | how to write run_workflow scripts; the tool is on |
| `native_swarm` | enable | swarms of agents (slash-command only); competes with nothing of ours |
| `native_swarm_sizing` | enable | a swarm guide; competes with nothing of ours |
| `native_swarm_coordination` | enable | a swarm guide; competes with nothing of ours |
| `swarm_monitor` | enable | a swarm role; competes with nothing of ours |
| `swarm_narrator` | enable | a swarm role; competes with nothing of ours |
| `swarm_pane` | enable | a swarm role; competes with nothing of ours |
| `memory` | disable | conflict: agy's own memory competes with DMK, the daimon's memory |
| `conversations` | disable | conflict: creates and deletes agy conversations, which the core and DaimonGateway own |
| `automation` | disable | conflict: cron automations start agy conversations outside the core (and need agy's language server); the schedule tool is off too |
| `generative_ui` | disable | conflict: inline HTML widgets would reach the person's surfaces (Telegram) as raw markup |
| `migrate-agent-settings` | disable | conflict: writes an agy plugin into ~/.gemini/config of the commands' HOME, over the owner's selection of skills and servers |
| `migrate-workflows` | disable | conflict: rewrites workflows into skills in ~/.gemini/config of the commands' HOME, over the owner's selection |
| `plugin` | absent (disabled) | manages agy plugins through agy's language server, which localharness has not; localharness loads no plugins |
| `ui-plugin-navigation` | absent (disabled) | opens panels of agy's UI, which localharness has not |
| `theme` | absent (disabled) | themes of agy's UI, which localharness has not |
| `swarm (plugin)` | absent (disabled) | an agy plugin; localharness loads no plugins (the swarm skills above are on) |

Every one is given unless it fights with something of ours or needs a part of
agy localharness has not (`BUILTIN_SKILLS` in `src/config.rs`).

## Health

- `daimon-agy-sdk-adapter --check-bridge HOME --oauth-client FILE [--model M]`
  prints whether the token is from the file or refreshed, the project, the
  model's remaining quota and its reset, and the models the account offers. It
  makes **no model call**.
- `STATE/agy-sdk-health.json` holds, at its top, `ok` and `alerts` (what
  needs a person: agy's `User-Agent` not derivable after an update of agy, a
  token that cannot be had, a misconfigured subagent), then the latest token
  state (`origin`, `ok`, why not), the `User-Agent` sent (or why not), the
  specialists configured and the latest upstream error (status, model,
  message, quota reset). `works` says what goes on now, also after a turn (null
  at rest): a close of the Topic waits for it. When the `User-Agent` could not be derived and Code
  Assist answers 404, the turn's failure says so too.
- `agy --version` is bounded to 10 s, reading included: a descendant of agy
  holding its output open cannot hold the relay. At most 4 KiB of its output
  is kept; the rest is drained and dropped.
- A 429 ends the turn as a quota refusal with the reset from
  `fetchAvailableModels`. A 503 or 529 is `busy`, and a 401 or 403 that a
  refresh did not fix is `unavailable`. localharness retries a model call at
  most twice.
- A `view_file` result is in the request as `functionResponse.parts[].inlineData`,
  and again in every later one. When a request passes 64 MiB (`MAX_BODY`; Code
  Assist served one of 51 MB, the Gemini API documents 100 MB) the bridge leaves
  out the oldest files until it fits and says so in `response.left_out`: those
  `parts` take no text. If it still does not fit the bridge answers 400 and the
  turn ends uncertain, as with any other error. Limit: a conversation with more
  than 64 MiB of plain text ends uncertain in every turn, and nobody proposes
  `/renew`. More than 1 GiB is not read, with the same end.

## Risks

- The Code Assist wrapping and the OAuth client are agy's, read from agy
  1.6.1. They are not a public API, and Google can change them.
- localharness is a pre-1.0 binary. Its protocol (protobuf JSON over a
  WebSocket) was read from the wheel's descriptors. A new version must be
  pinned on purpose and run through the conformance suite and a live smoke.
- One process per session. Each holds a localharness (Go) and a relay.

## Planner and executor per role

localharness has no planner/executor orchestration of its own. Its
`HarnessConfig` takes `models` (the main agent's model) and
`customSubagents[].model`. agy's `settings.json` `orchestrator` is a feature of
the agy CLI and does not reach localharness. The split is made with
specialists: the main model plans and calls a specialist on another model
(`--option subagent=...`, with `subagents=on`) for each task.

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
