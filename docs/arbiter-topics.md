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

The entry of an arbiter has `arbiter` in its configuration
([core-rewrite-entry.md](core-rewrite-entry.md)) and applies these rules
itself. None of them depend on the arbiter's or caller's prompt.

| Rule | Enforcement |
| --- | --- |
| One bounded turn, one answer | It answers each request once. A follow-up is a new request; each is its own consultation. |
| No goal or loop | It has no goal. |
| No onward requests | It asks nobody. |
| Quota, when configured | `daily_requests_per_caller` and `weekly_requests_per_caller`: what each conversation asks is counted per UTC day and ISO week (from Monday 00:00 UTC). A request over the quota is declined at once, with no turn, and the answer says when the quota opens, so whoever asked can hold it until then (`consult` with `hold.seconds`). |

The Gateway keeps the topics of `[[interaction.arbiter_topics]]` apart: it
gives them no request of its own, and no topic of theirs asks through it. They
are asked by the name that their entry gives them. The other limits of that
table were those of the consultations that the Gateway ran; they are still
read, so that a file that has them is accepted, and only `max_answer_tokens`
still has an effect, on an answer to one of those.

What those consultations were stays readable:

```sh
daimon-gateway --control CONFIG arbiter usage 50
```

The argument bounds the rows (1–200, newest first).

## Configuration

An arbiter is an ordinary conversation of the new core, opened as any other
([runbook](runbooks/core-rewrite-switch-on.md)), whose entry chooses its
harness, model and effort and has `arbiter` in its configuration:

```json
{"arbiter": {"daily_requests_per_caller": 5, "weekly_requests_per_caller": 20}}
```

`"arbiter": {}` makes it one with no quota. To keep the Gateway from asking it
too, name its topic in the `[interaction]` profile; the settings are read at
startup, and a topic twice, the integrating entry or an unknown field are
refused:

```toml
[[interaction.arbiter_topics]]
topic_id = 4101
```
