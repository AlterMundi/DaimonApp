# Qualifying an integrating conversation served by Claude

This is a duty-by-duty checklist for moving a daimon's general (integrating)
conversation from Codex to Claude (`interaction.general_harness = "claude"`).
Run it on every daimon of the fleet the same way. Each duty is the same as on
Codex, so the duties a Codex general performed are the reference.

Each move is **in place**: the general keeps its topic, session, history and
journal. The retained Codex thread stays as the general's binding identity and
read-only archive. No fresh topic is created and no history is dropped. The
same native Claude session then continues for every later turn and delivery.

The checklist has four layers:

0. **In-place readiness**: read-only, run on the receiving host before the switch.
1. **Configuration preflight**: read-only and run on the receiving host.
2. **Isolated fixtures**: a disposable Gateway database and a fixture Claude
   worker. No provider, Telegram or Matrix traffic, and nothing is written
   outside a temporary directory.
3. **Live receipts**: ordinary messages from the paired human after the
   switch, graded from the retained receipts.

The duty contract is [integrator-role-contract.md](integrator-role-contract.md).
The mechanics are in [general-conversation-harness.md](general-conversation-harness.md).
Boot probes are in [daimon-boot-checklist.md](daimon-boot-checklist.md).

## 0. In-place readiness (before the switch)

```sh
python3 -B scripts/topic_harness_migration.py entry-readiness --config /path/to/gateway.toml \
  --profile /path/to/entry-console-profile.json --codex-config ~/.codex/config.toml \
  --skills-root ~/.agents/skills
```

All of these must hold:

| Check | Pass rule |
|---|---|
| quiescence | no running Codex turn on the general |
| goal | no active Codex goal or Gateway goal loop. A paused goal stays paused and is named in the seed, never resumed. |
| uncertain originals | each one is settled by evidence (retained result, delivery receipt or recipient confirmation) or stays recorded as uncertain. None is replayed. |
| continuity seed | the seed for the whole history fits the 32 KiB bound. With a long history this needs a current Observer card for the general (`/interaction observe`): without one, `continuity_seed_long_history` reports a gap. |
| identity, MCP and skills | standing identity selected; MCP servers and skills at parity with the Codex profile |
| console profile | Code Mode, `strictMcpConfig`, the general's workspace, and an account pool or a pinned slot |

The owner stages the continuity seed for the general's session once, through
the owner control operation `topics continuity stage`
([topic-harness-migration.md](topic-harness-migration.md#continuity-seed-in-gateway)).
The first Claude turn of the general carries it and Gateway marks it
`consumed`. Later turns resume that native session, so the history goes in
once and is never re-sent.

## 1. Configuration preflight

```sh
python3 -B scripts/integrator_claude_qualification.py --config /path/to/gateway.toml
```

The command prints booleans only, so its output can be shared. It exits 1
when any check fails.

| Check | Why |
|---|---|
| `general_harness_claude` | the general is served by Claude |
| `claude_interaction_direct` | required by `general_harness = "claude"` |
| `worker_names_general_topic` | `--topic-models-v1` keeps one native session for the general and its deliveries |
| `worker_preflight_configured` | the worker profile is checked before a release |
| `authenticated_body_source` | the Claude route runs as an authenticated body |
| `general_quota_hold` | `claude_quota_resume_topics = "all"`; a topic list never covers the general |
| `standing_identity` | identity-first system prompt |
| `entry_configured` | the general's human, chat and topic |

## 2. Isolated fixtures

```sh
python3 -B scripts/integrator_claude_qualification.py          # console, pool, identity, MCP and skills
python3 -B scripts/integrator_claude_qualification.py --rust   # plus every Gateway duty's Rust fixtures
```

`ready` is true only when every duty is `ok` or `not_required`. The script's
`GATEWAY_DUTIES` is the source of each duty's status, fixtures and code paths;
a duty with status `gap` names the code path that still serves only Codex.

| Duty | What a pass shows |
|---|---|
| `entry_routing` | app and Telegram text originals take the general's Claude route |
| `fresh_binding_anchor` | a general without a Codex thread gets one stable binding identity |
| `returns_to_general` | each return is one attributed next-turn input; an uncertain one is never replayed; the owner can settle it |
| `heartbeat_attention` | heartbeat waits for an idle general and delivers one batch once |
| `mailbox_intake` | mail is admitted without a model and offered inside a heartbeat batch |
| `tribu_originals` | a Tribu original is one attributed delivery, not a human original |
| `mandatory_echo` | each exchange is echoed once with its attribution |
| `controller` | every integrating controller operation is open to the general's Claude turns |
| `voice_and_files` | voice transcripts, files and images take the Claude route with attribution |
| `claude_quota_hold` | a quota-refused original is continued once after the reset or on another pool slot |
| `steer_interrupt` | a human message enters the running turn; `/interrupt` and the stop phrase confirm a native stop; native acceptance and live progress are published |
| `goal_controls` | Telegram `/goal` set, status and clear reach the Claude goal; a goal round yields to waiting duties |
| `session_goal_self` | the general sets its own goal once from any of its turns; repeated sets are deduplicated and guarded |

## 3. Live receipts after the switch

Send these as ordinary messages from the paired human. Record what the store
and the echo show, never the model's own claim.

| Item | Probe | Pass evidence |
|---|---|---|
| L0 | "what were we talking about before the switch?" | the first Claude turn carried the seed (`topics continuity status` reports `consumed`); the answer names recent subjects from the history. The topic and session id are unchanged. |
| L1 | one app message and one Telegram message | one Claude reply each and one echo pair each |
| L2 | a reply to an earlier message in the app | the turn reads the quoted context and is not refused |
| L3 | a voice clip and a photo | transcript attribution and the image reach the turn |
| L4 | a message while the general is working | steered into the running turn (`turn_steered`), not queued until it ends |
| L5 | "stop" while a tool runs | `stop_order_interrupt` with `native_stop_confirmed: true` |
| L6 | a new task needing a work session | `create` or `dispatch` with the original `input_ref`; one owner |
| L7 | the next heartbeat | `general deliveries` (owner socket, read-only) shows it `delivered`, with one `heartbeat_reported` |
| L8 | `/goal <condition>`, then `/goal clear` | native goal set and cleared; heartbeat still delivered between rounds |
| L9 | a Live (voice) delegation | a Claude turn on the general; no new Codex turn on the retained thread |
| L10 | the boot probes | `daimon_boot_qualification.py plan/grade --role integrator` passes |

An `uncertain` delivery blocks the general's native session until the owner
settles it with evidence (`general settle-uncertain`). A heartbeat delivery cut
after its native start also leaves a heartbeat execution that this command does
not clear ([interaction.md](interaction.md)). Check for both before and after
the switch.

The switch is configuration (`general_harness = "claude"` on the same
`topic_id`) plus one restart. A rollback is the previous configuration: the
Codex thread is untouched, and the Claude session and its receipts are kept
for a later move. The fresh-topic procedure in
[general-conversation-cutover.md](general-conversation-cutover.md) is
historical. The fleet moves in place.