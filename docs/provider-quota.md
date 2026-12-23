# Provider quota: no cross-provider fallback

**Rule.** Decided by Nicolás (2026-12-08, originals 558be2d6 and 34f06164):
when a topic's provider is out of quota, Gateway never answers that topic
through another provider. The topic tells the paired human once, in plain
language, that its provider is out of quota and when it resets, and it
waits. Changing a topic's provider is only ever an explicit human decision,
carried out through configuration (for the general conversation,
`general_harness`; for a topic, its target `harness`).

Rotation among accounts of the **same** provider is not a provider change and
stays: the Claude account pool switches accounts and continues the same
native session ([claude-credential-pool.md](claude-credential-pool.md),
[claude-subscription-continuation.md](claude-subscription-continuation.md)).

This replaces the automatic provider fallback of 2026-12 (Codex↔Claude and
other adapters to Claude or Codex). That mechanism answered some turns on one
provider and others on another, so one conversation was split across two
native histories, and it switched without telling the human clearly.

## What happens

| Topic provider | Out of quota when | What the human sees | The saved original |
|---|---|---|---|
| Claude | every pool account is limited (`claude_account_limited`), or the single subscription reports `subscription_limited` | one notice with the reset (`provider_quota_wait`) | delivered to Claude by the ordinary delivery schedule once an account has room; selected topics also get the one-time continuation of [claude-subscription-continuation.md](claude-subscription-continuation.md) |
| Codex (the general conversation) | a turn fails with `usageLimitExceeded` before any native work | one notice: saved, an automatic attempt after the expected reset | continued once on the same Codex thread after the reset ([general_quota](#the-general-conversation-on-codex)) |
| Codex (a work topic) | the turn fails with the usage limit | Codex's own failure | stays with Codex |
| Muse, Antigravity, Qwen, MiniMax, Goose | the adapter refuses with `provider_quota_exhausted` | one notice with the reset | stays saved; the owner-selected quota continuation of that adapter applies where configured, otherwise the human sends it again |

The notice comes from `dashboard/alert_lexicon.json` (`provider_quota_wait`)
in `telegram.human_request_language`. It is projected at most once per topic
and reset. A notice that promises to continue also says from when to write again
if there is no answer: nothing announces later that it did not happen.
The reset can be an estimate (Codex that names none: one hour later), so the notice
calls the time expected and the continuation an attempt.

## Evidence

- A worker refusal before native submission for lack of room is kept on the
  retained original (`provider_exhausted`) and in `provider_exhaustion`.
- A Codex usage limit of the general is retained once in
  `general_quota_refusals`.
- The table `provider_fallbacks` and its audit entries are kept read-only as
  history of the retired mechanism; nothing writes them any more.
- `[interaction.provider_fallback]` in a profile is accepted and ignored.

## The general conversation on Codex

A Codex-served general (`general_harness` omitted or `"codex"`) whose turn
fails with `usageLimitExceeded` before any native work (no message, tool,
approval or question) retains the refusal once. The human hears once that the
message is saved and resumes automatically. When Codex has room again it is
continued exactly once on the same Codex thread as one Gateway-authored turn.
A refusal after observed work, uncertain effects, a Stop fence, a maintenance
hold or an open turn-failure circuit is never continued. Claude is never
called for it, even when a Claude worker is configured.

A Claude-served general (`general_harness = "claude"`) follows the Claude row
above, including the pool switch before the reset.

## Qualification

- `tests/provider_quota_io.py` drives the real binary with a synthetic
  Telegram, Codex app server and Claude/Muse workers, zero model calls: a
  Claude topic with every account limited, a Codex topic with its window
  full, a Muse topic at its quota and the Codex general at its usage limit.
  In each case no other provider is called, no provider fallback is recorded,
  the human hears once, and the Claude and Codex originals are answered by
  their own provider after the reset.
- Rust: `app::provider_quota` (notice text in every lexicon language).
