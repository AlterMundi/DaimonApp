# Consult-only arbiter topics

An arbiter topic is an owned work topic that other topics of the same paired
human consult for a second opinion. The intended pair is:

- **SabioGPT**: a Codex topic pinned to the "Astra" GPT-6.2 profile with
  reasoning effort `high`.
- **SabioClaude**: a Claude topic using Claude Fable 5.2 with effort `medium`.

An arbiter can do everything an ordinary topic can within one turn: its full
native tools (read code, repositories, logs and databases, shell, web) and
native subagents. What it cannot do is keep running: no goals, no `/loop`, no
onward requests and no autonomous continuation. Every consultation is one
bounded turn whose single answer returns to the requester and is visible in
both topics.

The Gateway enforces these rules at durable admission in
`interaction_session_requests`, in the same SQLite transaction as the
handoff. None of them depend on the arbiter's or caller's prompt.

## Rules

| Rule | Enforcement |
| --- | --- |
| One bounded turn, one answer | The first result of the arbiter closes the request (`returned`), whatever completion the worker declared. Later results never return. A follow-up is a new `session_request` (also from the same original); each is its own consultation. |
| Turn time cap | With `max_turn_minutes`, the Gateway stops any turn of the arbiter topic (consultation or human message, Codex or portable Claude) at the cap through the same cancellation a paired stop order uses. |
| No goal or loop | `goal` (local operation), `goal_prepare` (integrator controls), the Gateway goal loop and native Codex goal control are refused for an arbiter topic. A human `/goal` or `/loop` sent through Telegram into the arbiter topic (Codex or portable Claude ingress) is refused with a notice. Consultation text starting with `/goal` or `/loop` is refused. |
| No onward requests | An arbiter topic cannot itself start `session_request`, `goal` or onward handoffs, so a returned result can never start another arbiter turn. Attributed results already cannot start new requests. |
| Forced visible handoff | `report_to_topic` defaults to `true` and `false` is refused. The destination must support visible handoffs and the parent must be a paired original of the caller topic. The request and its result are published as handoff notices, using the existing visible-handoff path. |
| Usage log | `arbiter_consultations` retains request ID, caller, arbiter, parent, reason, evidence, request tokens, request and charge times, and the answer time, tokens and truncation. |

Optional owner limits apply only when configured:

| Limit | Enforcement |
| --- | --- |
| `require_reason_and_evidence = true` | The request must carry `reason` (at most 2000 bytes) and 1–16 `evidence` strings (each at most 2000 bytes), otherwise it is rejected with `arbiter_request_rejected`. Without it both are optional and, when given, keep the same bounds. |
| `daily_requests_per_caller` and `weekly_requests_per_caller` (both or neither) | Each caller topic has a daily (UTC day) and weekly (ISO week, Monday 00:00 UTC) quota per arbiter. A request over quota is admitted as a Gateway-created hold (`automatic: true`, `not_before` = first day start with room in both windows), released by the existing hold driver. Only when no window opens within the seven-day hold limit is the request refused. |
| `max_request_tokens` | The composed request must fit the cap. Tokens are estimated at one per four characters. |
| `max_answer_tokens` | The answer returned into the caller's context is cut at the cap with an explicit truncation marker. The visible result notice keeps the canonical answer. Without it the whole answer returns (within the ordinary 16000-character handoff bound). |

Callers read their current use with the local operation `arbiter_usage`
(listed in `capabilities` when arbiters are configured). The owner reads the
log through the local owner socket:

```sh
daimon-gateway --control CONFIG arbiter usage 50
```

The argument bounds the rows (1–200, newest first).

## On the new core

An entry with `arbiter` in its configuration
([core-rewrite-entry.md](core-rewrite-entry.md)) answers once, asks nobody and
has no goal, and counts what each conversation asks per UTC day and week. It
differs in one thing: a request over the quota is not held here. It is declined
at once, with no turn, and the answer says when the quota opens, so whoever
asked can hold it until then (`consult` with `hold.seconds`). The other owner
limits and the token log are the old engine's.

## Subagents on a cheaper model

An arbiter may use native subagents, on a cheaper model than its own:

- **Claude**: the topic's `topicModels` entry in the Claude owner profile takes
  `subagentModel` (for example `"sonnet"` or `"haiku"`). The worker sets
  `CLAUDE_CODE_SUBAGENT_MODEL` and `CLAUDE_CODE_SUBAGENT_MODEL_FORCE`, so
  Claude Code uses that model for every subagent and ignores the Agent tool's
  own `model` argument, `inherit` and agent definitions. A
  `subagentModel` naming Fable is refused at profile validation, so a Fable
  topic never fans out to Fable.
- **Codex**: the topic's `codex.session_profiles` profile file may carry
  `[agents] default_subagent_model` (and
  `default_subagent_reasoning_effort`); the Gateway passes only these two
  `[agents]` keys to the topic's native thread. Codex treats them as the
  default when a spawn call names no model.

## Configuration

The topics are ordinary owned work topics. Create them with the existing
creation paths, then mark them as arbiters. Do not create them by editing the
database.

1. Create the two topics. Use the owner creation command or a controller
   creation from an explicit human original (see
   [interaction.md](interaction.md#create-an-empty-topic-with-a-selected-worker)):
   - SabioGPT: an ordinary Codex topic.
   - SabioClaude: an empty topic with `empty_profile: {"harness": "claude"}`.
2. Pin the models:
   - SabioGPT: add a `codex.session_profiles` entry for its topic. The profile's
     `<profile>.config.toml` in the native home selects the Astra model and the
     subagent default, and `reasoning_effort = "high"` selects the effort:

     ```toml
     [[codex.session_profiles]]
     chat_id = -1001234567890
     topic_id = 4101
     profile = "sabio-astra"
     reasoning_effort = "high"
     ```

     ```toml
     # <codex home>/sabio-astra.config.toml
     model = "gpt-6.3-astra"
     model_provider = "openai"
     [agents]
     default_subagent_model = "gpt-6.1-terra"
     ```

   - SabioClaude: in the Claude owner profile,
     `{"topicId": "<session id>", "model": "claude-fable-5-2", "effort": "medium", "subagentModel": "sonnet"}`.
3. Enroll the topics (they already are when created through the creation
   journal) and mark them as arbiters in the same `[interaction]` profile:

   ```toml
   [[interaction.arbiter_topics]]
   topic_id = 4101
   max_turn_minutes = 45

   [[interaction.arbiter_topics]]
   topic_id = 4102
   max_turn_minutes = 45
   ```

   Limits are validated at startup: `max_turn_minutes` 1–240, daily 1–1000,
   weekly between daily and 7000, token caps 1–4000, distinct topics and never
   the integrating entry. Unknown fields are refused.
4. Restart the listener at a compatible maintenance window. The settings are
   read at startup.

## Provider exhaustion

A consultation of a Codex arbiter while Codex is known exhausted (a recorded
usage limit or a current window at 100%) is not admitted: the caller receives
`arbiter_unavailable` with `resets_at`, and nothing is sent. The caller can
consult another arbiter or ask again after the reset. A human message typed in
the arbiter topic itself waits for Codex like any topic
([provider-quota.md](provider-quota.md)); it is never answered through another
provider.

## Qualification boundary

Store and app fixtures cover each rule with SQLite transactions and synthetic
results (zero inference); the Claude worker fixture covers the subagent model.
They do not establish live Telegram delivery, the portable Claude adapter's
visible report or the model selection of a deployed topic. Verify those
through the receiving Gateway after deployment.
