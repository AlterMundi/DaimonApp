# Consult-only arbiter topics

An arbiter topic is an owned work topic that other topics of the same paired
human consult for one bounded second opinion. The intended pair is:

- **SabioGPT**: a Codex topic pinned to the "Astra" GPT-6.2 profile with
  reasoning effort `high`.
- **SabioClaude**: a Claude topic using Claude Fable 5.2 with effort `medium`.

The Gateway enforces the consultation rules at durable admission in
`interaction_session_requests`, in the same SQLite transaction as the
handoff. None of them depend on the arbiter's or caller's prompt.

## Rules

| Rule | Enforcement |
| --- | --- |
| Reason and evidence | `session_request` to an arbiter must carry `reason` (at most 2000 bytes) and 1–16 `evidence` strings (each at most 2000 bytes). Otherwise it is rejected with `arbiter_request_rejected`. The plain path without them is refused too. |
| Per-caller quotas | Each caller topic has a daily (UTC day) and weekly (ISO week, Monday 00:00 UTC) quota per arbiter. A request over quota is admitted as a Gateway-created hold (`automatic: true`, `not_before` = first day start with room in both windows). The existing hold driver releases it then. It is not dropped. A canceled or expired held consultation releases its slot. Only when no window opens within the seven-day hold limit is the request refused, with nothing retained. |
| Token cap | The composed request (reason, evidence and question) must fit `max_request_tokens`. The single answer returned into the caller's context is cut at `max_answer_tokens` with an explicit truncation marker. Tokens are estimated at one per four characters. The arbiter's native generation is not interrupted, and the visible result notice keeps the canonical answer. |
| Exactly one answer | The first result of the arbiter closes the request (`returned`), whatever completion the worker declared. Later results never return. One original instruction can consult each arbiter once; a follow-up needs a new human original. An arbiter topic cannot itself start `session_request`, `goal` or onward handoffs. Attributed results already cannot start new requests. |
| No goal or loop | `goal` (local operation), `goal_prepare` (integrator controls), the Gateway goal loop and native Codex goal control are refused for an arbiter topic. A human `/goal` or `/loop` sent through Telegram into the arbiter topic (Codex or portable Claude ingress) is refused with a notice. Consultation text starting with `/goal` or `/loop` is refused. |
| Forced visible handoff | `report_to_topic` defaults to `true` and `false` is refused. The destination must support visible handoffs and the parent must be a paired original of the caller topic. The request (with reason and evidence) and its result are published as handoff notices, using the existing visible-handoff path. |
| Usage log | `arbiter_consultations` retains request ID, caller, arbiter, parent, reason, evidence, request tokens, request and charge times, and the answer time, tokens and truncation. |

Callers read their current use with the local operation `arbiter_usage`
(listed in `capabilities` when arbiters are configured). The owner reads the
log through the local owner socket:

```sh
daimon-gateway --control CONFIG arbiter usage 50
```

The argument bounds the rows (1–200, newest first).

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
     `<profile>.config.toml` in the native home selects the Astra model, and
     `reasoning_effort = "high"` selects the effort:

     ```toml
     [[codex.session_profiles]]
     chat_id = -1001234567890
     topic_id = 4101
     profile = "sabio-astra"
     reasoning_effort = "high"
     ```

   - SabioClaude: with a Claude worker that declares `--session-selection-v1`,
     send `/model fable` (resolves `claude-fable-5-2`) and `/effort medium` in
     the topic (see [native-settings.md](native-settings.md)).
3. Enroll the topics (they already are when created through the creation
   journal) and add their limits to the same `[interaction]` profile:

   ```toml
   [[interaction.targets]]
   name = "SabioGPT"
   topic_id = 4101

   [[interaction.targets]]
   name = "SabioClaude"
   topic_id = 4102
   harness = "claude"

   [[interaction.arbiter_topics]]
   topic_id = 4101
   daily_requests_per_caller = 3
   weekly_requests_per_caller = 10
   max_request_tokens = 1500
   max_answer_tokens = 2500

   [[interaction.arbiter_topics]]
   topic_id = 4102
   daily_requests_per_caller = 3
   weekly_requests_per_caller = 10
   max_request_tokens = 1500
   max_answer_tokens = 2500
   ```

   Limits are validated at startup: daily 1–1000, weekly between daily and
   7000, token caps 1–4000, distinct topics and never the integrating entry.
   Unknown fields are refused.
4. Restart the listener at a compatible maintenance window. The settings are
   read at startup.

The numbers above are examples. Choose the actual quotas with the owner.

## Qualification boundary

Store and app fixtures cover each rule with SQLite transactions and synthetic
results (zero inference). They do not establish live Telegram delivery, the
portable Claude adapter's visible report or the model selection of a deployed
topic. Verify those through the receiving Gateway after deployment.
