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

## Controls and evidence

- `[interaction.provider_fallback] enabled = false` turns it off (diagnosis
  only); the original-delivery loop must be enabled for it to run.
- `provider_fallbacks`, `provider_exhaustion` and the audit entries
  `provider_fallback_started`, `provider_fallback_requeue` and
  `provider_fallback_returned` record each step. The original's
  `--control CONFIG input delivery ID` status shows the fallback attempt.

## Limits

- The entry (general conversation) and topics created with their own worker
  profile keep their route.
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
  the return carries the fallback seed.
- Rust: `store::provider_fallback` tests and
  `app::provider_fallback` tests.
