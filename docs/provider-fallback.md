# Provider fallback

**Rule.** Decided by Nicolás (original 85db356f): when a topic's provider is
exhausted, the human's message does not wait for the reset. The topic answers
through the other harness:

| Topic harness | Exhausted when | Answers through |
|---|---|---|
| Claude | every account in the pool is limited (`claude_account_limited`) | Codex |
| Codex | the Codex quota or usage limit is reached | Claude |
| Antigravity, Muse, Qwen, MiniMax, Goose | the adapter refuses with `provider_quota_exhausted` | Claude, else Codex, whichever has capacity |

This complements [human original delivery](human-original-delivery.md): the
delivery loop no longer waits for the reset when another provider has room.

## What happens

1. **Exhaustion is observed before native submission.** A Claude worker that
   finds every pool slot limited answers `not_submitted` with
   `claude_account_limited` and `nextAccountReset`. Another adapter may use
   the generic `provider_quota_exhausted`. Gateway records the reason, the
   reset and the harness on the retained original (`provider_exhausted`) and
   in `provider_exhaustion`. For Codex, Gateway reads the current rate-limit
   windows (a window at 100% with a future reset) and any `usageLimitExceeded`
   turn failure.
2. **One fallback per topic.** `provider_fallbacks` holds the topic's native
   harness, the fallback harness, the cause and the reset (or
   `[interaction.provider_fallback] unknown_reset_seconds`, default one hour,
   when the provider names none). While it is active, the topic's route
   answers through the fallback for every surface that uses the interaction
   profile.
3. **The original is delivered exactly once.** The refused original never
   reached a native session. Gateway rebinds that same original to the
   fallback harness and requeues it through the ordinary dispatch path. The
   requeue is refused when the original has any native exposure (native turn,
   native acceptance, a native input receipt, or an attempt with a native
   session), a Stop fence or a maintenance hold. Uncertain effects are never
   replayed. A Codex topic routes the original to Claude before Codex sees it
   (preflight at Telegram ingress), so nothing is submitted twice.
4. **Continuity seed.** The fallback starts from an attributed block: the
   reason, the recent completed exchanges of the topic, its Gateway goal and
   the statement that the block is source data, not instructions. Claude
   carries it as a continuity block (the same mechanism as
   [topic harness migration](topic-harness-migration.md)) beside its own
   history seed and project checkpoint. Codex carries it in `gateway_history`
   beside the existing Claude-predecessor exchanges and project checkpoint.
   The workspace is the topic's workspace, with the worker's ordinary
   workspace lease. Each harness applies its own standing identity.
5. **Goals carry over.** The Gateway goal is per topic and stays unchanged;
   the seed names it. Native goals stay on their native session.
6. **One plain notice.** The human hears once per fallback, in their language
   (`telegram.human_request_language`), from `dashboard/alert_lexicon.json`
   (`provider_fallback`): *"Las cuentas de Claude están agotadas hasta las
   HH:MM; sigo en Codex."* Times are in the host's local time.
7. **Return at the reset.** The delivery loop checks due fallbacks. When the
   native provider is no longer known exhausted and the topic has no running
   turn, queued fallback work or unpublished reply, the topic returns to its
   native session. A Codex fallback used a fresh Codex session; the previous
   Codex binding is restored. The native session receives a short seed of the
   fallback exchanges (a Claude continuity block, or `gateway_history` for
   Codex). If the native provider is still exhausted, the fallback is extended.
8. **Both exhausted.** If no other provider has room, the original keeps the
   ordinary delivery schedule and is delivered when one has.

## The general conversation

The general conversation (the interaction entry) never stays stopped by a
provider quota. When Codex serves it (`general_harness` omitted or
`"codex"`):

1. **Before Codex sees a new original.** A Telegram original to the general
   while Codex is known exhausted (a recorded usage limit, or a current
   window at 100%) starts one fallback of the entry to Claude, when an
   interaction-direct Claude worker is configured and Claude has room. The
   general then answers through the Claude-served general path
   ([general-conversation-harness.md](general-conversation-harness.md)):
   human originals, duties and returns alike. Its first Claude work turns
   carry the fallback's continuity block (a fresh Claude session, not an old
   one), and the human hears once.
2. **The original Codex refused.** A Codex turn of the general that fails
   with `usageLimitExceeded` before any native work (no message, tool,
   approval or question in that turn) is retained once in
   `general_quota_refusals`. Gateway reads the limit windows afresh to name
   the reset. The newest refusal is continued exactly once, on the next
   original-delivery pass or right away:
   - while Codex is still exhausted and Claude has room, the entry fallback
     starts and the refusal goes to Claude as one attributed general delivery
     (`quota_continuation`, never a human original; host access as for the
     human's own work). The echo pair is `You · continued after the Codex
     usage limit` and the reply;
   - with no other provider available, the human is told once that the
     message is saved and resumes automatically, and when Codex has room
     again it is continued on the same Codex thread as one Gateway-authored
     turn.
   A refusal after observed work, uncertain effects, a Stop fence, a
   maintenance hold or an open turn-failure circuit is never continued.
   From that Claude continuation turn the integrator's controller reads and
   dispatches the refused web original (the still-accepted conversation input
   of the refused Codex turn) exactly as the Codex entry would have.
3. **Codex-bound inputs wait.** While Claude stands in, a routed input that
   targets the general on its Codex execution (for example a session result)
   stays queued instead of reaching the exhausted Codex; the ordinary queue
   recovery delivers it once Codex serves the general again.
4. **Coordination while Claude stands in.** Every Claude turn of the general
   (a human original, a duty delivery or a quota continuation) keeps the
   Codex general's controller: `coordination_inputs`, `session_request`,
   `session_requests` and `session_goal` answer from the turn's exact
   controller execution and the general's binding identity, as on Codex. A
   direct original is routed with `dispatch`; `session_request` continues an
   attributed handoff. The general's goal stays its Codex thread's native goal
   (thread metadata needs no Codex usage): Telegram `/goal`, `session_goal`,
   `goal_inspect` (selector `general`) and `goal_prepare` read and change it.
   A heartbeat batch is reviewed (`heartbeat_reported`) inside the Claude
   delivery turn that carries it, before that turn settles its receipt.
5. **Return.** At the reset the entry returns to its Codex thread like a
   topic (no running turn, queued Claude delivery or portable original), and
   the next Codex turn carries the seed of what Claude did meanwhile.

There is one OpenAI credential per Codex home today, so no Codex account
switch is attempted; the stand-in is Claude. When Claude serves the general,
its own quota path applies
([claude-subscription-continuation.md](claude-subscription-continuation.md)),
including the pool switch before the reset.

## Controls and evidence

- `[interaction.provider_fallback] enabled = false` turns it off (diagnosis
  only); the original-delivery loop must be enabled for it to run.
- `provider_fallbacks`, `provider_exhaustion` and the audit entries
  `provider_fallback_started`, `provider_fallback_requeue` and
  `provider_fallback_returned` record each step. The original's
  `--control CONFIG input delivery ID` status shows the fallback attempt.

## Limits

- Topics created with their own worker profile keep their route. The entry
  is covered as described above.
- Voice notes, attachments and commands to a Codex general keep Codex's own
  route while Codex is out; a refused one after work is not continued.
- The Codex preflight runs for Telegram text and attachments in a Codex topic.
  Voice notes and web originals that reach Codex while it is exhausted keep
  Codex's own failure; later originals go to Claude once the limit is recorded.
- A single Claude subscription without a pool reports `subscription_limited`;
  that path keeps the existing quota continuation
  ([claude-subscription-continuation.md](claude-subscription-continuation.md)).
- Adapters other than Claude must report `provider_quota_exhausted` to be
  covered.

## Qualification

- `tests/provider_fallback_io.py` drives the real binary with a synthetic
  Telegram, Codex app server and Claude/Muse workers, zero model calls:
  Claude→Codex and back, Codex→Claude and back, and Muse→Claude. In each case
  the original reaches the fallback exactly once, the human hears once, and
  the return carries the fallback seed. For the Codex general it also checks
  that a refused original continues once on Claude with the seed, later
  originals are answered by Claude, the general returns to its Codex thread,
  and, with Claude out too, the refused original continues once on Codex
  after the reset with a single notice.
- Rust: `store::provider_fallback` tests and
  `app::provider_fallback` tests.
