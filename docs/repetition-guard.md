# Repetition guard

Nicolás, 2026-12-08: when a session in any topic, on any model, keeps repeating
the same (or almost the same) reply, Gateway stops every loop that topic has.
The incident that motivated it: #Refactor, a Claude console with a native
`/goal` whose Stop hook re-continued it, answered "Sigo esperando tu mensaje."
about 1,400 times in 85 minutes; every repeat reached Telegram and the account's
quota ran out.

## Detection (model-free, any language)

Every outgoing assistant reply of a topic is observed where it leaves the
topic:

- a persistent Claude console's reply outside any Gateway turn
  (`topics console-output`, posted by the console's forwarder);
- a completed routed turn (every portable harness, Claude console turns
  included), where a Gateway goal would admit its next round;
- a completed foreground turn (Codex topics).

The deploy canary's synthetic probe (`deploy-canary` surface) is never
observed.

Text is normalized (Unicode NFKC, lowercase, only letters and digits) and
compared as character 5-gram shingles with Jaccard similarity. There are no
word lists: Spanish, English, Cyrillic and Japanese are compared the same way.
A reply repeats when it is at least `threshold` similar to one of the eight
replies before it, so alternating between two wordings is a loop too. Replies
shorter than eight characters (acknowledgments) never trip.

Only automatic replies count: a human message to the topic between two replies ends any run, so answers to the human never trip the guard. A topic is looping when:

- `consecutive` (K, default 3) replies in a row repeat, with no human message
  to that topic between them;
- more than `rate_replies` (M, default 6) replies arrive within
  `rate_window_minutes` (W, default 10) with no human message, every pair at
  least `rate_threshold` (default 0.7) similar;
- velocity, whatever the words: more than `velocity_continuations` (default
  5) automatic replies in a row, each less than `velocity_seconds` (default
  20) after the previous one, with no human message. Any loop this fast with a
  model in the middle is almost surely a mistake.

A persistent Claude console applies the velocity rule natively as well: its
Gateway-owned Stop hook (`adapters/claude/console-hook.py`) reads the tail of
its own transcript and answers the next Stop with Claude Code's
`continue: false` once the same limit is passed, so the loop ends at the
console even before Gateway sees the repeats. A native `/goal` is then paused;
the next human prompt resumes it, and Gateway's own stop clears it. On the
2026-12-08 transcript this refuses within about 30 seconds of the loop
starting (the loop ran 85 minutes).

## Cost on ordinary work

Nothing runs before a reply is delivered, and nothing is added to what the
model reads. Turn replies are observed after delivery on a blocking worker
thread; a console reply outside turns is observed when its forwarder posts it.
One observation is one short transaction (about 1-2 ms on the live journal:
the human-input check scans only ingress rows newer than the topic's previous
reply). The Stop hook adds about 10 ms after a reply is final.

## What happens on a trip

One episode per topic (`topic_repetition_trips`), and in this order:

1. **Stop the loops of that topic only.** A running Gateway turn of the topic
   gets its harness's own interrupt. Codex: the native thread goal is cleared.
   Other harnesses: the Gateway goal is cleared and no next round is admitted.
   A Claude console looping outside Gateway turns is stopped by its forwarder:
   the repeat it posts is answered with `loop_stop`, and the forwarder presses
   the console's interrupt key while Claude works, then types `/goal clear`
   and reports what the transcript confirmed (`topics loop-stop`; at most three
   attempts per episode). Never a global Stop, never another topic.
2. **Hold back the repeats.** A console reply outside Gateway turns that trips
   the guard, and every later near-duplicate of the episode, is retained in
   `topic_repetition_replies` (text, time, episode) and is not published to
   Telegram or the web. A routed or foreground turn's reply is that turn's
   answer and is still delivered; its loop is stopped instead, so no further
   round produces another one.
3. **One notice** in the topic, in the human's language
   (`telegram.human_request_language`): "Frené el objetivo de este topic:
   estaba repitiendo la misma respuesta. Tus mensajes entran normalmente."
4. **Receipts.** The stop receipt is retained on the episode and in the audit
   log; one Alerts incident (`problem_code` `session_repetition_loop`) goes
   through the existing goal-recovery Alerts outbox; `/status` in the topic
   shows the guard's line and that the goal was cleared by the guard.
5. **Human input is always admitted.** The guard never touches ingress. A human
   message to the topic ends the episode; the next reply is delivered again and
   a later loop is a new episode.

A reply that is not a repeat also ends the episode.

## Owner controls

`topics repetition [CHAT THREAD]` lists recent episodes with their rule,
counts, stop receipt and native console stop.

## Configuration

`[interaction.repetition_guard]`, all optional: `enabled` (true),
`consecutive` (3), `threshold` (0.85),
`rate_replies` (6), `rate_window_minutes` (10), `rate_threshold` (0.7),
`velocity_continuations` (5), `velocity_seconds` (20).

## Deploy canary

The canary worker echoes a probe's nonce exactly, so the deploy check is
unchanged. Anything else written in the canary topic gets one short explanation
in the human's language instead of a technical echo.
